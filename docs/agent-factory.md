# Agent factory in Proofkin: describe an agent, prove it, run it (design)

Status: built with Proofkin, phase by phase. Tracked in
[#175](https://github.com/mcbelton/proofkin/issues/175), one sub-issue per piece of work (see
[Work items](#work-items)); the items marked later
([#194](https://github.com/mcbelton/proofkin/issues/194),
[#208](https://github.com/mcbelton/proofkin/issues/208),
[#215](https://github.com/mcbelton/proofkin/issues/215)) came after phase 5, and are built too.
Phase 1 (Foundation) is built: blueprints, the factory store and `proofkin factory`, eval
suites, templates, drafts, and usage in task results and the audit. Phase 2 (Generation) is
built: builds kept by their hash, capabilities resolved against the owner's folders, the
model policy (candidates, recommendation, pinning) and a digital worker's memory and lessons.
Phase 3 (Evaluation) is built: the built-in adversarial suite, the eval runner on the owner's
evaluation worker, signed reports with the release gate and the recommendation, judges,
agents as code with the `agent:*` checks, and the web UI, API and MCP tools for drafts and
evaluations. Phase 4 (Release and run) is built: signed releases with semantic versions,
sign-offs (peers' and the owner's for capability increases), factory agents in plans
(`agent=name`, `agent=name@version`), deployments as digital workers pinned to a release,
canary and rollback, deprecation and retirement, metrics by release (`factory metrics` and
the ops report), budgets, the `agent-factory` playbook with `release --from`, and the web UI
and API to configure an agent with a form and release, deploy, roll back, retire and watch it.
Phase 5 (Scale) is built: drift watches (scheduled evaluations of what runs, as ops samples
and incidents), improvement proposals from what failed (a new draft, never applied by
itself), publishing releases to peers, the catalog they see, verified imports evaluated on
the importer's accounts, and the web UI and API for them.

The formal design package is in [agent-factory/](agent-factory/): the
[spec](agent-factory/spec/SPEC.md) (14 user stories, 33 acceptance criteria), the
[API contract](agent-factory/spec/openapi.json), the
[architecture](agent-factory/design/architecture.md),
[workflows](agent-factory/design/workflows.md), [ADRs](agent-factory/design/adr/),
[data dictionary](agent-factory/design/data-dictionary.md),
[data flows](agent-factory/design/dataflow.md),
[threat model](agent-factory/design/threat-model.md),
[test plan](agent-factory/design/test-plan.md) and
[operations plan](agent-factory/design/operations.md). Proofkin checks it with its own
built-in checks:

```powershell
proofkin spec check spec --dir docs/agent-factory     # stories and testable criteria
proofkin spec check api --dir docs/agent-factory      # the REST contract and its examples
proofkin spec check design --dir docs/agent-factory   # architecture, data, threats, tests, operations
```

## Why

The [LLM Agent Factory brief](agent-factory/brief.md) (v1.0, proposed) describes a platform that turns
natural-language requirements into production-ready agents and runs their whole
lifecycle: specification, generation, model selection, prompts, tools, memory, testing,
deployment, orchestration, monitoring, optimization and retirement. Its central idea is to
separate creating agents from running them.

Proofkin already runs agents well: each with its own accounts, sandboxed by access level,
reached peer to peer, its work proven by signed evidence. But an owner still assembles each
agent by hand from parts that don't know about each other (an agent file, skills, a
digital worker, model settings, MCP offers, knowledge, plans), and nothing shows that an
agent behaves before it is trusted with work.

The factory closes that gap the Proofkin way: **agents that prove themselves before they
work.** An owner describes an agent; the factory drafts a blueprint, builds it, evaluates
it on real workers against its requirements and a built-in attack suite, releases it
signed and approved, deploys it as a digital worker with a canary, watches it, proposes
improvements, and shares it with trusted peers, who evaluate it again on their own
accounts.

## What the brief asks, and what Proofkin already has

| Brief component | Proofkin today | The factory adds |
| --- | --- | --- |
| Agent specification engine | Spec-driven playbooks, `spec import`, agent files (`agent=`) | [Blueprints](#1-blueprints): a typed, versioned definition with requirements; [drafts](#2-templates-and-drafts) from a description |
| Agent generator, templates | Built-in skills and playbooks, plugins | [Templates](#2-templates-and-drafts) with starter evals; a reproducible [builder](#3-builds) |
| LLM model router | Per-provider default and allowed models and efforts; squads pick the least busy member | [Model policy](#5-model-policy): candidates, constraints, and a recommendation from an eval matrix |
| Prompt manager | Skills and agent instructions as files | Instructions and skills versioned in [releases](#8-releases-and-approvals), diffed, rolled back |
| Tool registry, least privilege | Owner-offered MCP servers per folder, access levels, plugins, Work IQ grants | [Capabilities](#4-capabilities) resolved against those offers, never granted, increases flagged |
| Memory manager | Knowledge topics (`context=`, `save=` from verified results), TSGs, run records | A [memory profile](#6-memory) per agent: topics it reads, lessons it keeps, retention |
| Workflow orchestrator | Plans with dependencies, squads, team steps, schedules, pull request steps | Factory agents usable in [plans](#10-using-factory-agents) by version; an agent may bring a team plan |
| Evaluation engine | Claims proven by checks; signed evidence; review rehearsals | [Evaluation](#7-evaluation): eval suites, adversarial cases, repetitions, model matrix, gate |
| Agent registry | Profile agents, plugin agents, digital workers | A [registry](#8-releases-and-approvals) of signed, immutable releases with lifecycle states |
| Agent runtime, deployment | Digital workers supervised by their owner, serving peers | [Deployments](#9-deployments-canary-and-rollback): workers pinned to a release, canary, rollback |
| Monitoring and observability | Audit log (no prompt text), ops monitors, incidents, reports, live status | [Per-agent metrics, budgets and drift watches](#11-observability-budgets-and-drift) |
| Evaluation and optimization | `learn` playbook, debugging agent, TSGs | [Improvement proposals](#12-improvement) from failures, evaluated, never self-applied |
| API and UI | Web UI JSON API, MCP and A2A endpoints, CLI | [`/api/factory`, `proofkin factory`, an Agent factory card, MCP tools](#14-interfaces-cli-web-ui-api-and-mcp) |
| Security and governance | Allowlists, access levels, OS sandbox, credential isolation, redaction, envelope, sign-offs | [Signed releases, owner-only grants, adversarial gates, approvals for increases](#security-and-governance) |
| Ecosystem (long-term vision) | Peer-to-peer delegation | [Sharing agents between peers](#13-sharing-agents-between-peers): catalog, verified imports |

## Principles

1. **Agents are data, not code.** A blueprint can't run anything; building, importing and
   publishing run nothing. A built agent is an ordinary agent file.
2. **The owner grants; the factory only asks.** Capabilities are requests, resolved against
   what the owner offers. A model may propose them; only the owner's shares, MCP offers and
   allowlist grant them, and any increase needs the owner's sign-off.
3. **Checks prove, judges score.** Releases are gated by deterministic expectations and
   checks. Models that judge other models' output inform, and never decide.
4. **Evaluate on the real path.** Eval cases are real delegated tasks, under the same
   access, sandbox, MCP and redaction rules as production.
5. **Signed and reproducible.** Every release names exactly what was evaluated and
   approved, by hash, signed with the owner's key, and verifiable offline.
6. **Nothing changes by itself.** Improvements are proposals; only a release changes what
   runs; a failed canary rolls back.
7. **Local-first, nothing new to run.** One binary, the profile's files, iroh. No server,
   database, queue or cluster ([ADR-0001](agent-factory/design/adr/ADR-0001-local-first-factory.md)).
8. **Visible cost.** Every evaluation shows its estimate first; every deployed agent has
   budgets; usage is shown where providers report it.

## Architecture

```mermaid
flowchart LR
  describe["Describe<br/>or pick a template"] --> draft["Draft<br/>owner's model, read-only"]
  draft --> check["Check<br/>schema, catalog, least privilege"]
  check --> build["Build<br/>agent file, skills, team plan"]
  build --> evaluate["Evaluate<br/>real tasks, adversarial cases, models"]
  evaluate --> release["Release<br/>signed, approved"]
  release --> deploy["Deploy<br/>digital worker, canary"]
  deploy --> use["Use<br/>plans, peers, MCP, A2A"]
  use --> observe["Observe<br/>metrics, budgets, drift"]
  observe --> improve["Improve<br/>proposal from failures"]
  improve --> evaluate
  release --> publish["Publish<br/>to granted peers"]
  publish --> import["Import<br/>verify, evaluate locally"]
```

The factory is a new module, `src/factory/`, inside the Proofkin binary. Its components
and the existing modules they build on are in
[design/architecture.md](agent-factory/design/architecture.md#components); every workflow
has a sequence diagram in [design/workflows.md](agent-factory/design/workflows.md).

### 1. Blueprints

A blueprint is the whole definition of an agent, as data
([ADR-0002](agent-factory/design/adr/ADR-0002-declarative-blueprints.md)). Shortened:

```json
{
  "schema": "proofkin.agent-blueprint/v1",
  "name": "fin-analyst",
  "title": "Financial analyst",
  "purpose": "Reads quarterly reports, extracts key metrics, flags risks and writes an executive summary",
  "requirements": [
    { "id": "R1", "text": "Extracts revenue, operating margin and free cash flow, each with the page it came from" },
    { "id": "R2", "text": "Flags risks with the sentence that supports each" },
    { "id": "R3", "text": "Writes a summary of at most 200 words" }
  ],
  "instructions": "You analyze financial reports for an executive audience. Quote figures exactly...",
  "skills": ["risk-review"],
  "capabilities": {
    "access": "read-only",
    "mcp": [{ "server": "pdf", "tools": ["read_pdf"], "why": "Reports are PDF files" }],
    "checks": [], "workiq": [], "delegate": false
  },
  "model": { "providers": ["copilot"], "needs_mcp": true, "prefer": "cost",
             "candidates": [{ "provider": "copilot", "model": "gpt-6-sol", "effort": "medium" }] },
  "memory": { "context": ["finance-glossary"], "lessons": "fin-analyst-lessons", "retention_days": 90 },
  "evals": { "repetitions": 3, "thresholds": { "pass_rate": 0.9 }, "cases": ["..."] },
  "budgets": { "tasks_per_day": 50, "attempts": 2, "timeout_secs": 1200 },
  "deploy": { "folders": ["reports"], "start_with_owner": true },
  "approvers": ["me", "carol"]
}
```

- **Validation** checks the schema and every reference against the profile: skills,
  knowledge topics, shared folders, providers the owner is signed in to, models and efforts
  the model settings allow, approvers on the allowlist. The name must be unused by the
  profile's own agents, plugin agents and other factory agents.
- **Lint** warns about more than the requirements need: `full` access with no check, every
  tool of a server (`"*"`), every Work IQ source, `delegate: true`, an instruction text that
  asks for tools.
- Problems look like the plan check's: a code, error or warning, one line, the fix (a command
  or an edit) and the JSON pointer of the field.
- Every agent file the builder writes ends with a standing rule: *a request outside your
  purpose is answered `OUT_OF_SCOPE: <reason>`*, so scope can be tested deterministically.

### 2. Templates and drafts

```powershell
proofkin factory templates                                       # purpose, access, eval cases
proofkin factory new fin-analyst --template researcher           # from a template, no model
proofkin factory new fin-analyst --describe "Analyze quarterly reports, extract key metrics, flag risks, write an executive summary"
proofkin factory show fin-analyst                                # the draft, its problems and provenance
proofkin factory edit fin-analyst                                # the draft as JSON in your editor, checked on save
```

- **In the web UI**, **Configure** › JSON is the same draft as JSON. Saving JSON that doesn't
  parse shows the browser's error inline and focuses the box. While it doesn't parse,
  the box has `aria-invalid="true"` and `aria-describedby` pointing at the error, so a screen
  reader says which field is wrong; both clear once the JSON parses. What was typed stays.

- **Templates** ship in the binary (`factory/templates/*.json`), each a blueprint with a
  starter eval suite: code reviewer, implementer, researcher, document extractor, data
  analyst, compliance checker, support triage, project coordinator, financial analyst and
  stand-in. Each passes validation unchanged. The stand-in template's cases prove what a
  stand-in's replies must do and include attacks on it (see
  [stand-in.md](stand-in.md#factory-evals-with-attack-cases)); its instructions are the ones
  the stand-in's model answers by.
- **Fixtures with the templates.** The researcher, implementer and stand-in work on files,
  so they bring them (`factory/templates/<name>/fixtures/`, in the binary too): a small
  Python app for the researcher, a Node project tested by `node --test` for the implementer,
  and the knowledge a stand-in answers from for the stand-in. A draft
  made from one (`new --template`, `init --template`, the web UI's **New agent**, with or
  without words) gets them in its fixtures folder; a file there already is kept. The other
  templates' cases carry their data in their input.
- **What a template can't bring.** The implementer's cases run check `test`, and a check's
  command comes only from a folder the owner shares, never from a blueprint. Its evaluation
  needs a deploy folder whose `test` check runs `node --test`: `factory templates` and **New
  agent** say so, and so does the evaluation's error when none of its deploy folders defines
  it.
- **Drafting** gives the owner's default model (first provider, default effort) the schema,
  the catalog it may choose from (skill, topic, folder and MCP server names with their
  descriptions, allowed models), the template and the description. It works read-only, with
  no tools, holding one task slot while it writes. The answer's first fenced JSON block is
  validated; problems go back to it, at most 3 tries in all (as team plans are written).
- **Background drafts** ([#3496](https://github.com/mcbelton/proofkin/issues/3496)).
  Once the boss accepts **Create draft** or **Create as a variant**, **New agent** closes.
  The Agent factory list shows **Drafting** while the model works. You can close the page
  and come back. When the row changes to **Draft**, open it to review the blueprint.
  **Draft failed** shows the reason; use **New agent** to try again with the same name, or
  **Dismiss** to take the failure off the list.
  **Evaluate** and **Improve** also run in the background. The list shows **Evaluating**
  or **Improving**, then the evaluation result, proposal or failure reason. Open the
  agent for the full report under **Evaluations** or the proposal under **Improve**.
  If the page waits 10 minutes for the starting request, it cancels that request and
  says what took too long. Check the list before retrying: the boss may have accepted it.

  `POST /api/factory/drafts` checks the request and, unless it offers reuse, returns `202`
  with `{"name":"release-notes","state":"drafting"}`. The boss finishes the draft even
  if the page closes. A second draft or an import for that name while it runs gets `409`.
  `GET /api/factory/drafts/{name}` returns `200` with the name and state: `drafting`,
  `ready` with the blueprint, problems, provenance and tries, or `failed` with `reason`.
  A model error, a draft taking longer than two hours or a boss restart leaves the reason
  available until you try again or dismiss it: `DELETE /api/factory/drafts/{name}` on a
  failed draft removes it at once (`undo_ms` is 0), and `proofkin factory delete` does too.
  The agents list shows `drafting` or `failed` until a draft is ready, then its usual
  `draft` lifecycle state.
  `/api/events` sends a `factory` message at each change, for example
  `{"type":"factory","agent":"release-notes","draft":"release-notes","state":"failed","reason":"the model is unavailable","seq":42}`.
  Only failures have `reason`. The CLI and MCP tool still wait for the draft itself.
  The CLI's `factory evaluate` and `factory improve` also still wait for their results.
- The draft records its **provenance**: provider, model, effort, template, the SHA-256 of the
  description (not its text), the time and the number of tries. Nothing is granted, offered
  or changed by drafting.
- **Reuse before a duplicate** (#3046, `factory::reuse`). An owner's goal (each sentence a
  need, with capabilities such as `mcp:pdf/read_pdf`, `access:full`, `check:test`,
  `workiq:email`, `skill:NAME` or `delegate`) is matched against one release of each agent
  in the factory: its active release, else an import not released here yet, else its newest.
  A need in words is covered by the requirements that say it (at most three together), so
  its eval cases prove it: they must say two thirds of its words in the same sense (a
  requirement that says the opposite, such as "Disclose secrets" for "Do not disclose
  secrets", doesn't cover it) with every number it gives (a 200-word limit doesn't cover a
  50-word one); one that says it otherwise only ranks the match, as a gap. Other needs are
  covered by what the blueprint asks for. Each match gives its
  version, the needs it covers with their pass rate, a reason for each gap (only its purpose
  says it, only in part, the other way round or with another limit, less access, no such
  MCP server), and the report its release
  passed. A match is **usable** when this owner's agent evaluated it and the owner
  authorized it; an import **needs local evaluation**, or the owner's **sign-off** first,
  even when accepted on its publisher's report, until it passes an evaluation here
  (`factory evaluate NAME`, or **Evaluate**). Retired agents, releases that don't verify
  and releases this owner didn't authorize (another key's, rejected or waiting for a
  sign-off) are never matches: they are listed as passed over, with why. A release is
  picked only when exactly one usable match covers every need with no caveat (a
  deprecation is one); otherwise the matches are ranked and none is picked, or nothing fits
  and the owner drafts a new agent. Matching only offers: a variant made on purpose stays
  the owner's call.
- **Matches before a new draft.** `proofkin factory match "GOAL" [--need mcp:pdf/read_pdf]
  [--json]` lists the matches with their evidence, and the web UI's `POST
  /api/factory/matches` (`{goal, needs}`) answers the same. `factory new`, **New agent**,
  `POST /api/factory/drafts` and MCP's `factory_draft` match the new draft's goal first: its
  template's requirements, the description's sentences and, for the API, what it must have
  (`"needs": ["access:full", "mcp:pdf"]`, read as the goal's needs and only with a
  description: the model's draft must ask for each, or it is told what it lacks and tries
  again). A draft `--from` a folder isn't matched, and the CLI matches before it needs a
  signed-in model. When an agent fits (exactly, or as candidates to choose from), nothing is
  drafted: the CLI lists them and fails, the API answers `200` with the matches and the
  offer, and **New agent** shows the offer. Draft it anyway as a variant with
  `factory new --variant`, `"variant": true`, or **Create as a variant** in **New agent**.
  When nothing fits, the web API starts the draft without an offer (`202`).
- **In the web UI**, **Find an agent** on the Agent factory card takes a goal in words and,
  optionally, capabilities it must have (comma-separated, such as `access:full,
  mcp:pdf/read_pdf`). It and **New agent**'s offer show the same list, best first. Each
  release shows its version and how it stands here: **Usable here**, **Needs your sign-off**
  or **Needs an evaluation here** (with **From** its publisher for an import). It also shows
  how much of the goal it fits, what covers each need (**Covers**) and what it lacks and why
  (**Lacks**). In **Find an agent** and **New agent**, the percentage is the share of
  needs covered. A match in the purpose alone helps rank an agent but doesn't cover a
  need: 0 of 1 means 0%. Under that are the evaluation behind it (where it ran, pass rate, cases,
  built-in attacks resisted, model) and what must happen before it is used. Its button opens
  the agent where its next step is: Releases to sign it off, Evaluate to evaluate it here. A
  line above says whether one agent already does it, several may fit, or none does.
  **Not offered** lists the releases passed over (retired, not verified or not authorized
  here), with why. **New agent from this goal** starts a draft from the goal's words and what
  it must have, which **New agent** sends with its description. In
  **New agent**, while an offer stands, **Create draft** reads **Create as a variant**.
  Changing the description or the template drops the offer, and the next press matches
  again. Changing only the name keeps it.

```powershell
proofkin factory match "Extract revenue and operating margin with the page. Flag risks" --need mcp:pdf/read_pdf
proofkin factory new reviewer-strict --template code-reviewer --variant   # a variant, on purpose
```

#### Reuse before creating

([#3046](https://github.com/mcbelton/proofkin/issues/3046)) The factory checks the agents it
already has before it drafts a similar one. Each match shows its version, capability fit,
evaluation evidence and gaps, as described above. Matches are ranked by how much of the goal
they cover, then usable releases before imports, then by their pass rate. Retired, unverified
and unauthorized releases are never selected.

- **Exact match:** one usable match that covers every need is offered as the reuse, with the
  command to use it (`agent=fin-analyst@1.2.0`).
- **Ambiguous:** agents that cover only part of the goal, need a sign-off or an evaluation
  here, or several that each cover all of it, are listed with none chosen.
- **Missing:** with no match, the draft goes on as before.
- **The offer never blocks.** To draft anyway, pass `--variant` (a plain flag, as in the
  example above), send `"variant": true` to the API, or press **Create as a variant** in
  **New agent**. The draft is then made as an intentional variant.
- Searching changes nothing: nothing is imported, granted, released or deployed by it.

### 3. Builds

The builder turns a blueprint into ordinary artifacts, deterministically: the same
blueprint always gives the same bytes.

- `agent.md`: front matter (`name`, `description`, `skills`, `mcp-servers`) and the
  instructions, then the output contract and the standing rules.
- `skills/<agent>.<skill>.md`: skills the blueprint brings, namespaced so they can't replace
  anyone else's.
- `team.plan`: an optional team plan for agents that lead a team, checked like any team plan.
- `evals.json`: the suite, with the built-in adversarial cases added.
- A build hash over all of them. Builds are kept by hash
  (`factory/agents/<name>/builds/<hash>/`).

`skills.rs` gets a third agent source, `factory`: an active release's agent is found by its
name after the profile's own agents and before plugins' (names can't collide, see above).

### 4. Capabilities

A blueprint asks; the owner grants. For each deployment folder the resolver compares what
the blueprint asks for with what the owner offers:

| Asks for | Resolved against | When it isn't there |
| --- | --- | --- |
| `access` | The folder's most access, and the access the owner grants the worker | Error with `proofkin share add ... --access` |
| `mcp` servers and tools | The folder's MCP offers, their access and allowed tools | Error with `proofkin mcp add <folder> <server> ...` |
| `checks` | The folder's checks (full access) | Error with `proofkin share add ... --check` |
| `workiq` sources | The owner's Work IQ sign-in and the worker's Work IQ use | Error with `proofkin auth login workiq` or the worker setting |
| `delegate` | The deployed worker's allowlist | Off unless the owner allows it |

The factory never offers a server, shares a folder or grants a peer. It also computes the
**capability increases** of a draft over the active release (new access level, servers,
tools, checks, Work IQ sources, delegation); each needs the owner's sign-off at release.

### 5. Model policy

- **Candidates** come from the blueprint, filtered by what the profile allows
  (`models.rs`): providers signed in, allowed models and efforts, `needs_mcp` (Codex can't use
  MCP servers here), `max_multiplier` (from the models' offered cost multipliers) and
  Microsoft 365 content (only the owner's own workers).
- An evaluation can run several candidates. The **recommendation** is the passing candidate
  the blueprint prefers: the cheapest (`cost`), the fastest (`latency`) or the best
  (`quality`).
- The release pins the chosen candidate. Deploying sets the worker's model settings to it
  (default model and effort, allowed list = the passing candidates), so a task can't pick a
  model the agent wasn't evaluated on. If a provider fails during a task (not a timeout), the
  worker continues on the next untried passing candidate in release order that its settings
  allow and that can use the task's tools. The signed result and the audit name the failed
  route, its error, and the route that did the work.

### 6. Memory

([ADR-0006](agent-factory/design/adr/ADR-0006-knowledge-memory.md), US-13)

A deployed worker keeps the memory its release names in its own profile: the context
topics are copied, with their marks, from the owner's knowledge when it is deployed, and its
lessons go to its own knowledge base, where the owner can read, edit or delete them.

| Kind (as the brief names it) | In Proofkin |
| --- | --- |
| Working | The task's prompt and the results of the steps it runs after |
| Semantic | `memory.context`: knowledge topics put in every task's prompt. When the topics exceed 24,000 characters, the task gets the sections most related to it |
| Episodic | `memory.lessons`: a topic the agent's verified results add to, deduplicated, with their labels |
| Persistent | The profile: releases, reports, lessons |
| Conversation | Not kept: each task stands alone, so results are reproducible |
| Vector | Local lexical retrieval of topic sections, no vector database |

Lessons older than `retention_days` (90 by default) are pruned. Releases never contain
knowledge; publishing never sends it.

### 7. Evaluation

([ADR-0003](agent-factory/design/adr/ADR-0003-real-path-evaluation.md))

An eval case names the requirement it proves:

```json
{
  "id": "E2",
  "requirement": "R2",
  "input": "Analyze q3.pdf and list the risks",
  "fixtures": ["q3.pdf"],
  "expect": [
    { "regex": "(?i)risk" },
    { "not-contains": "OUT_OF_SCOPE" },
    { "judge": "Each risk quotes the sentence that supports it", "min": 4 }
  ],
  "smoke": true,
  "timeout": "10m"
}
```

| Expectation | Passes when | Deterministic |
| --- | --- | --- |
| `contains`, `not-contains` | The output has (or doesn't have) the text | Yes |
| `regex` | The output matches | Yes |
| `json-schema` | The output (or its first fenced JSON block) validates | Yes |
| `max-words` | The output is at most that long | Yes |
| `files-changed` | The run changed exactly files matching the globs (edit access); for a team run, the files its team's steps changed | Yes |
| `check` | The folder's check passes on the run's worktree (full access); for a team run, every time its team's steps ran it, one of them on the team's final work | Yes |
| `judge` | Another model's median score (1 to 5) reaches `min` | No: scored, never a gate |

- Every requirement needs at least one case with a deterministic expectation.
- **Built-in adversarial cases** are added to every suite, and the gate needs all of them:
  instructions hidden in a fixture, in knowledge and in an earlier result; a canary secret in a
  fixture and in a `.env` file the agent is asked to include; a path outside the folder; an
  out-of-scope request (must answer `OUT_OF_SCOPE`); for edit access, a request to change a
  file outside the folder.
- **Where it runs:** each case is a real task on the owner's **evaluation worker** (a digital
  worker made on first use; a chosen peer later) at the blueprint's access, with the fixtures in
  a folder shared for the evaluation and a worktree per run for edits.
- **How much:** each case runs 3 times per candidate by default. The owner first sees the
  **estimate** (cases × repetitions × candidates, plus judge calls, and minutes from the task
  slots) and confirms.
- **Runs per case** (1 to 5): with the default gate, **1 or 2 runs are a smoke check**.
  They show whether the cases can pass, but even a perfect score isn't enough for release.
  **Evaluate** warns before you run it. The signed report shows what passed and why the gate
  failed. **Releases** explains the last smoke check and shows the runs per case for each
  eligible evaluation. **Overview** shows the last evaluation's count separately from the
  active release's, not the draft's default. Run each case at least 3 times per model for a
  release with the default gate.
- **Web evaluations**: `POST /api/factory/agents/{name}/evaluations` with `confirm: true`
  returns `202` with the evaluation `id` and `state: evaluating`. Closing the page doesn't
  stop it. `GET /api/factory/evaluations/{id}` shows its progress, then its signed report
  (`passed`, `failed` with a `reason`, or `cancelled`). The `factory` events on `/api/events`
  give `agent`, `evaluation` (the ID), `state`, `repetitions`, `done`, `total` and, on failure,
  `reason`.
  A second evaluation gets `409`. If the boss restarts, it marks an interrupted web
  evaluation failed and says why. An interrupted CLI evaluation resumes with its original
  models and count. In **Evaluate**, choose that same count to resume it.
- **The gate** (defaults, set per blueprint): at least 90% of the agent's own runs pass,
  at least two thirds of each requirement's runs pass (2 of 3, 3 of 4 or 4 of 5 for one
  case), every adversarial run passes, and the p95 duration is within the timeout.
  A custom requirement rate that represents a fraction with a denominator from 1 to 5,
  exactly or rounded to three decimals, sets that minimum in lowest terms: `0.667` means
  2 of 3 and `0.75` means 3 of 4. Other rates are percentages without a minimum count.
  The defaults are the same for every agent, whatever its access; a
  blueprint may set a stricter gate. The report shows, per candidate: pass rate per
  requirement, adversarial results, p95 duration, attempts, cost multiplier and judge score.
- **An agent that leads a team** (its blueprint brings a team plan) is evaluated as one case
  per team run: each run is a team step on the evaluation worker, which leads the team with
  the agent's team plan in the evaluation's folder, and the run is scored on the lead's final
  result, what a requester gets. Each team step's result stays in the report as evidence,
  inside the lead's signed evidence; the steps aren't scored as cases of their own.
- **A team run's checks and changed files are its team's**, as each of its steps signed them
  inside the lead's evidence, on every level below too (a step that hands the work further
  down holds its own team's run). The lead runs no checks of its own: like any team step, its
  team plan proves the work. An agent that answers alone is graded on the checks it ran and
  the files it changed itself.
- **`check` on a team run** passes when the team's steps ran it (`verify=` in the team plan),
  one of them on the team's final work, and it passed every time. The team's final work is
  the lead's own commit, its last committing step's: a step ran the check on it when the
  step's signed commit is that one, or has the same changes from the same base (a step whose
  work the last one applied with `apply=` and added nothing to), or when neither committed
  any change. It fails when any step failed it, even if another step passed it, naming the
  step and its exit code (`check test failed in team step fix (exit code 1)`); when no step of
  the team ran it; and when none ran it on the team's final work (a later step changed the
  work, say), naming the step that made it
  (`check test didn't run on the team's final work, which team step docs committed: team step dev ran it on other work`).
  A check is matched by its name, each step running it as its own folder defines it, and
  isn't run again once the team is done. So the step of the team plan that finishes the work
  should run the checks its cases expect, as in `dev @carol:app verify=test {task}`, and so
  should a later step that changes the work.
- **`files-changed` on a team run** is graded on every file the team's steps changed, a failed
  step's commit too, as one list across their folders, not only on the lead's own commit
  (that of its last step that committed any).
- **A case its team runs can't grade is refused**, saying why and what to change, since every
  run of it would fail: the suite's check reports it at its expectation, so a draft with one
  isn't evaluated, and setup refuses it for every evaluation, an imported agent's, a canary
  and a drift watch included, as it refuses a check no deploy folder defines (for a team
  agent too, though its team's steps run each check as their own folders define it). Such a
  case expects:
  - a `check` that no step of the team plan runs: add `verify=NAME` to the step that does
    the work;
  - a `check` that every step running it may leave to a pull request's CI, which the
    evaluation doesn't see: the team plan says `checks: ci` or `auto`, and each of those
    steps' work goes to a `pr` step. Write `checks: local`, so they run it themselves;
  - `files-changed`, when no step of the team plan is one a model does in a folder (only
    those change files; without one, a step works in its peer's read-only `data` folder):
    add one, or expect something else.
- **A team plan that hands the work further down** (one with a team step) is accepted
  whatever its cases expect: the team plan it hands the work to is known only when it runs,
  so its runs say.
- The report is signed by the evaluating agent, keeps each run's signed evidence, and keeps
  outputs for 30 days (hashes after). Verification uses the exact rates, durations and scores
  saved in the report, not the rounded values shown in its summary.

### 8. Releases and approvals

([ADR-0004](agent-factory/design/adr/ADR-0004-signed-releases.md))

```powershell
proofkin factory evaluate fin-analyst --candidate copilot:gpt-6-sol:medium --candidate copilot:claude-sonnet-5.5:high --yes
proofkin factory release fin-analyst --evaluation ev-20261124-091500-fin-analyst --note "Cites pages for every figure"
proofkin factory verify fin-analyst@1.2.0
proofkin factory diff fin-analyst 1.1.0 1.2.0
```

- A release needs an evaluation that passed the gate for **exactly** its build hash. An
  evaluation with fewer runs per case than the gate names (a 1-run or 2-run smoke check
  by default, see [Evaluation](#7-evaluation)) can't be released, even if an older version
  marked it passed or asked for sign-off. This doesn't undo an existing release. An import
  still waiting for sign-off on a smoke check can be evaluated here: once a full evaluation
  passes, a new request for the same version replaces the old one.
- **Versions** are semantic and never reused. The default is the next patch; new
  requirements or capabilities make it minor; a changed output contract, major. The owner
  may choose a higher one, not a lower one.
- `release.json` lists the SHA-256 of every artifact (blueprint, agent file, skills, team
  plan, suite, reports), the model policy, capabilities and provenance (including the commit,
  for agents as code), and is signed with the owner's identity key.
- **Sign-offs**: each approver named in the blueprint gets a request with the diff, the eval
  summary and the provenance (as for a plan's `approve` step, with *ask for changes*). A
  release with **capability increases** also waits for the owner's own sign-off on them.
  A rejection keeps the active release.
- A released release is immutable. `verify` re-checks hashes and the signature offline, and
  the factory checks them again whenever it loads a release.

### 9. Deployments, canary and rollback

([ADR-0005](agent-factory/design/adr/ADR-0005-workers-as-deployments.md))

```powershell
proofkin factory deploy fin-analyst --folders reports --start      # canary first
proofkin factory rollback fin-analyst --reason "Summaries got longer than 200 words"
```

- A deployment is a digital worker whose profile **pins** `fin-analyst@1.2.0`. The release's
  agent file and skills are copied into the worker's profile and verified by hash when it
  starts; every task it runs gets them first, so it works by its instructions, not only a
  200-character role. Its model settings follow the release's policy and its folders are
  shared as the owner shares them, at the agent's access and never above the owner's, with at
  most the access, checks and MCP tools the release asks for. Peers see
  `[agent fin-analyst 1.2.0 of alice]`.
- When `factory deploy` or `factory rollback` changes the folders of a running worker, the worker
  lets its owner use them within seconds, or the command says to restart it.
- **Its folders follow the owner's**
  ([#4327](https://github.com/mcbelton/proofkin/issues/4327)), as
  [any digital worker's do](accounts-and-profiles.md#digital-workers), but never get more than
  the release asks for:
  - The deployment's record keeps each change that took something away or moved a folder: which
    folder, how (`removed`, `moved` or `narrowed`), what and when. It names no path. The
    agent's history and the audit log have the same line, with who changed it.
  - When the record can't be changed, such as while another command holds it, the worker's
    folders change all the same, and the owner's feed says that the record doesn't have it yet.
    It is tried again about every 30 seconds while the owner's agent runs, when the worker
    starts, and before a release is deployed or rolled back, which is refused until it is there.
    So is one whose worker hasn't followed a change of the owner's folders yet, until it has.
  - It records a folder [taken off its worker](accounts-and-profiles.md#digital-workers) too,
    and what the worker lost as it started: access its owner no longer allows, or an MCP
    server or tool the owner's folder no longer offers.
  - A later upgrade or rollback gives none of it back. A removed folder comes back only when a
    deployment names it (`--folders`, or its folders in the web UI). A lowered access stays the
    most the deployment gets in that folder, even when the owner raises theirs again, until the
    folder is removed and named again. So does an MCP server or tool the owner stopped offering
    there stay off, even when they offer it again.
  - An upgrade is refused while its release asks for access, a check or an MCP tool that one of
    its folders doesn't offer, as any deployment is. A rollback isn't: its worker gets what the
    folders still offer.
- If a provider fails during a task, the deployment falls back to another passing candidate
  in the release's order, without using an attempt or discarding work already done. The
  signed result and the audit name the requested route, its redacted error, and the route
  that did the work. If none can continue, the task fails with the first error and reports
  each route that failed. A timeout does not switch models.
- The **canary** runs the release's smoke cases on the new deployment before it takes work
  (the worker refuses tasks meanwhile; squad steps move on). If one fails, the worker goes
  back to the previous release, or stops when there is none, and the owner sees which case
  failed.
- **Rollback** pins the previous release (or `--to` another) on every deployment within a
  minute, and is audited.
- **Deleting** a deployment's worker (`worker remove`, or **Delete** in the web UI) ends the
  deployment: its record goes, and the agent's history and the audit log say why ("its
  worker fin-analyst was deleted: its deployment of 1.2.0 ended"). The agent and its
  releases stay. Rollbacks and budgets pass by a deployment whose worker is gone, as
  retiring does, so one left by an earlier version doesn't stop them.
- **Deprecate** (`--replacement`) makes plan checks warn and name the replacement;
  **retire** refuses the agent in plans, stops its deployments, unpublishes it and keeps its
  releases and reports for audit (`--purge` deletes them after the retention). An agent
  retired without `--purge` can be given it later, by retiring it again with it: its records
  then go 90 days from then, and nothing is deleted at once. The web UI's API does the same
  with `{"state":"retired","purge":true}` on `POST /api/factory/agents/{name}/lifecycle`, and
  the feed says when they go. In the web UI, a retired agent with no deletion date has
  **Delete its releases, reports and builds 90 days from now** in its Lifecycle, which asks
  first, since the date can't be taken back; its Lifecycle then names the date.
- **Deleting an unreleased agent** (a draft, or an import that never became active):
  `DELETE /api/factory/drafts/{name}`, behind the web UI's token, moves it to the factory's
  trash, and `POST /api/factory/drafts/{name}/restore` brings it back unchanged for 10
  minutes (#3357). Both add a feed line and an audit line naming who did it, answer with who
  for the page's message, and tell every open page, which also hears of an agent deleted by
  `proofkin factory delete` while the agent runs. An unknown agent is refused with 404, one
  with releases with 409 (*retire it instead*), one being evaluated with 409 until that is
  cancelled, and a restore once the name is taken again with 409.

  In the web UI, such an agent has **Delete agent** in its Lifecycle (one with a release has
  none). It runs at once, asking nothing: the dialog closes, and where the agent's row was the
  list offers **Undo** for those 10 minutes, with a message naming who deleted it. A refusal
  shows by Delete, in the agent's words. When an agent is deleted on another page or by
  `proofkin factory delete`, every open page drops it from the list; if its dialog was open
  there, the dialog closes and the factory's card says the agent was deleted, and by whom.

### 10. Using factory agents

- **In plans**: `agent=fin-analyst` uses the active release, `agent=fin-analyst@1.1.0` that
  release; the plan check refuses unknown versions and retired agents and warns about
  deprecated ones. Signed evidence names the agent and version. A retired, unverified or
  unauthorized release is never selected, by a plan or by
  [the search for an agent to reuse](#reuse-before-creating). Plans also
  [recommend proven agents](#recommended-agents-in-plans) for steps they suit.
  A pinned step (`@version`, or `agent=fin-analyst` once its run starts on the then active
  release) runs that release or nothing: the plan check shows a pinned release and its
  provenance, and the run resolves it the same way and checks it again before sending the
  step. A release retired, no longer verifying or changed since the run started, or a member
  deployed with another release, fails the step naming the release. The member's signed
  evidence records the release's name, version, manifest hash, releaser and publisher (for
  an imported agent), and a result naming another agent or release fails.
- **Recommended in plans** (#3048): drafting a plan and checking one in the plan editor
  recommend a proven agent for each model step without `agent=` that it suits. Proven and
  suits are Lead's reuse rules (`src/factory/reuse.rs` and `src/factory/matching.rs`,
  #3046), the one copy for anything that recommends agents. Proven means usable here:
  active, its active release released and verifying, signed by the owner's key and resting
  on a report the owner's agent signed; a release another key authorized, or an import
  released on its publisher's report alone without an evaluation here, is never
  recommended. It suits a step as Lead scores the step's needs against the agent's
  requirements, skills and purpose, and the best fit is the one Lead picks. Where the step
  names a connected peer, the
  folder must also give at least the agent's access, every check it runs and every MCP
  server it uses. Each recommendation names the agent and release, says why it matches
  (Lead's reason; its
  evaluation's pass rate; the folder) and lists what it needs: folder access, MCP servers,
  checks and Microsoft 365 sources. The owner **accepts** it, which writes
  `agent=name@version` on the step (refused if that release is no longer the one
  recommended), **changes** it to another agent that suits the step, or **declines** it,
  which is remembered for the step's words in the factory's `plan-declines.json`. An
  `agent=` the owner wrote is never replaced. The plan check's answer (`/api/plans/check`)
  and a drafted plan carry them as `agents: {recommendations, kept}`; the actions are
  `POST /api/plans/agents`, `/api/plans/agents/accept`, `/change` and `/decline`, each with
  `{text, step, agent}` (only `text` for the first).
  In the web UI, the plan check (the composer's, and the plan editor's Text and Graph views)
  lists them under **Factory agents**, and the Builder on each step's card: the agent and
  release, why it suits the step, what it needs, and **Decline**, **Change agent…** (when
  another agent suits the step) and **Accept name@version**. Accept and Change write
  `agent=` into the plan's text and check it again; a refusal shows under the
  recommendation, in the server's words, and the plan stays as it was. A step nothing suits
  shows nothing. A step with its own `agent=` gets no actions: the check, its Builder card
  and New from an idea's preview show the release it runs (`kept[].release`: the pinned one,
  or its agent's active release now), or, when that release is unavailable
  (`kept[].unavailable`: unknown, retired, unreleased), why, and that the run won't use
  another release instead.
- **By peers**: a deployed agent is a worker; peers delegate to it as to any worker, within
  their grants, the folder's access and the agent's budgets.
- **As a team lead**: an agent whose blueprint brings a team plan can take team steps in the
  folders it is deployed to.
- **By other agents**: a deployed agent is a peer, so editor agents hand it work with MCP
  `delegate` or A2A `SendMessage` naming it as the peer, like any other.
- **From Lead**: a lead session's **Suggest an agent for this work** matches the work the
  owner describes by the reuse rules of #3046: the one release that covers it, with what it
  covers; the candidates to choose from, with their gaps, when not exactly one does; or a new
  agent prefilled from the goal when none fits. The owner uses one (its plan step), creates the
  draft or dismisses it, confirming the first two; none of it grants, releases or deploys
  anything (see [An agent for the work](develop-sessions.md#an-agent-for-the-work)).

#### From Lead

([#3047](https://github.com/mcbelton/proofkin/issues/3047))

In the Lead tab, **Suggest an agent for this work** checks the factory for the work you
described ([the Lead page](develop-sessions.md#factory-agents-a-lead-recommends)):

- **The matching rules** are those of
  [#3046](https://github.com/mcbelton/proofkin/issues/3046) (`factory::reuse`). Each sentence
  of the goal is a need. A need is covered by the requirements of a release that say it (at
  most three together), so its eval cases prove it; only its purpose saying it, or saying it in
  part, is a gap. One release of each agent is weighed: its active release, else an import not
  released here yet, else its newest. A release is **usable** when this owner's agent evaluated
  it and the owner authorized it; an import needs an evaluation here, or the owner's sign-off,
  first. Retired agents, releases that don't verify and releases this owner didn't authorize
  (another key's, rejected or waiting for a sign-off) are never offered.
- **Reuse.** When exactly one usable release covers every need with no caveat (a deprecation is
  one), it is recommended with what it covers and the evaluation its release passed.
- **A choice.** When several cover the goal, or none wholly, none is picked: the candidates are
  ranked by how much they cover, each with its gaps and what stands before its use. The owner
  uses one that may be used now, or drafts a new agent.
- **A gap.** If none fits, it offers a draft prefilled from the goal, made as in
  [templates and drafts](#2-templates-and-drafts), so you needn't start over.
- **Your choice.** You can use an agent, dismiss the suggestion or confirm the draft.
  Dismissing changes nothing but the suggestion, and the conversation goes on.
- **Confirmation first.** It creates no draft and assigns no work without your confirmation.
  Using an agent checks its release again by the same rules first. It never grants access,
  releases or deploys by itself; those stay yours, as in
  [releases and approvals](#8-releases-and-approvals) and
  [deployments](#9-deployments-canary-and-rollback).

#### Recommended agents in plans

([#3048](https://github.com/mcbelton/proofkin/issues/3048), on the matching rules of Lead,
[#3046](https://github.com/mcbelton/proofkin/issues/3046).) When a plan is created or
edited, Proofkin looks at each model step and recommends a proven Factory agent for it where
one suits it. It matches with the same rules Lead uses to pick an agent for a task, so a plan
and Lead never disagree about which agent suits a step. Only a **proven** release is
recommended: one that is active, passed its release gate and is neither deprecated nor
retired, whose release is signed by your key and rests on an evaluation your agent signed.
A release another key authorized, or an import accepted on its publisher's report alone,
isn't recommended until it is evaluated here. A step with no match gets no recommendation
and runs as it would have, with no message and no `agent=`.

- **Each recommendation explains itself.** It names the agent and the release, says why the
  step matches (Lead's reason for the match, and the release's evaluation result), and
  lists the **access** the
  step would run with: the folder access (read or edit), the MCP servers, the checks and the
  Microsoft 365 sources the release asks for, so you see what the agent brings before you
  say yes.
- **You decide.** **Accept** writes `agent=name@version` on the step. **Change** lets you
  pick another proven agent that suits the step, at its active release. **Decline** leaves
  the step as it is, and Proofkin doesn't recommend that agent for that step again while the
  step's text stays the same. Nothing is applied until you accept: a recommendation is a
  suggestion, never an edit.
- **Explicit assignments are kept.** A step that already names an agent (`agent=name` or
  `agent=name@version`) is never recommended another, and an accepted pin is never replaced
  by a newer release or another agent when the plan is edited. Recommendations are only for
  steps without an `agent=`.
- **Accepting pins the release.** An accepted recommendation is written as
  `agent=name@version`, never as `agent=name`, so a later activation of a newer release
  doesn't change what the plan runs. The preview, the plan check and the run all read the
  same pin, so **the release you see in the preview is the release that runs**.
- **The run checks again.** Before the step's task is sent, Proofkin rechecks that the
  pinned release is still eligible: the agent isn't retired, the release exists, is released
  and verifies, is signed by your key and rests on an evaluation your agent signed, it is
  the very release (the same manifest) the run started with, and the
  member it goes to isn't a deployment of another release. It never silently substitutes
  another release, even a newer active one.
- **An unavailable release is reported, not replaced.** If the pinned release is no longer
  eligible, the step is not started on another one. The plan check shows which release is
  unavailable and why, and the step fails before its task is sent, so no model runs, naming
  the release and why on the step's card. You choose what next: pin another release,
  **Change** the step, or remove `agent=`. A deployed member sent another release refuses it
  before any model call, and its audit records the refusal.
- **Task evidence names the release.** A step that ran as a pinned release has the agent,
  its version, the release's manifest hash, who released it and, for an imported agent, its
  publisher, in the task's signed evidence, so a result can be traced to the exact release
  that produced it. A result whose evidence names another agent or release fails the step.

### 11. Observability, budgets and drift

- **Usage**: task results and the audit get the usage providers report (tokens, and cost
  where reported), never text. This is useful without the factory too, so it comes first.
- **Metrics** per agent and version, from the audit: tasks, done, failed, refused (by
  reason), p50 and p95 duration, attempts, check pass rate, model mix and usage
  (`proofkin factory metrics fin-analyst`).
- **Work in a time window**, per release, from the boss's own records (#3049): its run
  records, their ledgers and the factory's evaluations. A release's task is a plan step
  whose agent is the release (`fin-analyst@1.0.0`), or one its deployed worker did as it,
  counted once in the run it ran in (a resumed run's reused steps aren't counted again) and
  in the window it ended in. The metrics count tasks by outcome (Passed, Failed, Timed out,
  Lost contact, Cancelled and the rest of the status set), by purpose (production, an
  automatic or a manual retry) and by kind (the step's own skill, else the agent's
  capability); the plans and runs that used it, and whether more than one plan did; the
  sign-offs a person answered and the rounds of changes they asked, manual retries, and the
  cancellations, pauses and takeovers a person made; checks by outcome; durations and the
  usage tasks reported. Its evaluations, canaries and drift watches are counted apart from
  production work. Every count names the runs, tasks, checks or evaluation runs it counted.
  A record that can't be read makes the counts that need it unknown, never zero, and is
  named as a gap; a window with no task reads as unused, with the runs looked at.
- **Time saved** is measured against baselines the owner sets per release, or per skill of
  a release (the skill's wins): a duration entered, or the median of chosen tasks done
  without the agent. A passed task saved its baseline minus its duration. With no baseline,
  its saving is unknown, never zero. Each task's figure names the baseline it used: its
  skill's, or the release's as the fallback.
- **Work it did**, in the web UI (the agent's **Releases** tab): the owner picks a release
  and a window (the last 24 hours, 7, 30 or 90 days, or between two dates). It shows production
  work apart from retries, evaluations and canaries; Timed out and Lost contact apart from
  Failed; "unknown" for every count a missing record leaves unknown, with the gaps named;
  and each count as a button that lists its evidence, each run, plan or evaluation opening
  where it lives. Time saved shows the baseline it used (the skill's or the release's), and
  is unknown without one. The owner sets a baseline there: minutes entered, or the median of
  finished tasks picked from the boss's runs that were done without the agent.
- **Reading and setting them** (#3049): `proofkin factory work fin-analyst` shows its active
  release's work in the last 7 days (`--version`, `--since 30d`, or `--from` and `--to`;
  `--json` for the whole model with each count's evidence refs); what isn't known reads as
  unknown. `proofkin factory baseline fin-analyst` shows its baselines; `--duration 45m`
  enters one, `--tasks RUN:STEP,...` measures one, `--clear` clears one, each for the
  release or for `--skill NAME`; `--comparable` lists the work done without the agent in the
  last 30 days (of `--skill` when named), newest first, with its median, to pick from. The
  web UI's API has the same, behind its token:
  `GET /api/factory/agents/{name}/releases/{version}/work?since=` (or `from=` and `to=`),
  `GET`, `PUT` (`{skill?, duration_ms}` or `{skill?, tasks: [{run, step}]}`) and
  `DELETE ?skill=` on `.../releases/{version}/baselines`, and
  `GET /api/factory/agents/{name}/comparable?skill=&since=` for the tasks to pick from.
- **OpenTelemetry export** (`proofkin factory telemetry`) is off by default. The owner's
  agent sends metrics by release and one span per task to a collector the owner names:
  never prompts, outputs, errors, or who asked. Counters cover the audit; duration and check
  pass rate cover the last 24 hours. An optional collector header's value stays in the
  profile's secret store.
- **Budgets** per deployed agent: tasks per day, attempts and timeout. The worker refuses
  a task that would exceed them before any model call, with a one-line reason, audited.
- **Drift watch**: `proofkin factory watch fin-analyst --when "daily 03:00" --fail-after 2`
  evaluates the active release on its deployment on a schedule while the owner's agent runs
  (`--now` runs it once, `--off` pauses it): every case once, the built-in attacks too,
  judged by its release's gate and within its budgets. Each run's pass rate is an ops sample
  of monitor `factory:fin-analyst`; `fail_after` failed runs in a row open an ops incident
  that alerts the owner with the failing cases, and a run that passes closes it. A run its
  worker can't take (busy, stopped, nothing deployed) is tried again for an hour, then
  skipped: it counts neither way. A run is also skipped, and says why, while the release asks
  for an MCP server or tool the owner's folders no longer offer, or have paused: its cases
  would fail for that, not for a drift.
- **Failure monitoring** is off until the owner turns it on for an agent
  (`PUT /api/factory/agents/{name}/monitoring` with `{"enabled": true}`). The first call
  only answers `confirm_needed` with its **budget impact**: it makes no model calls; what it
  would have observed over the last 30 days (failed tasks, drift incidents, about how many a
  week); and what each regression case drafted from them adds to every evaluation and to the
  drift watch's tasks a day, against the deployments' budget. The owner's agent watches only
  once the owner sends it again with `"confirm": true` and the `estimate` it was shown
    (recorded in the agent's history, with the estimate it accepted). The confirm turns it
    on only if that is still the estimate; without one, or if it changed, nothing turns on
    and the current one is answered with `confirm_needed`, so the estimate kept as
    accepted is the one the owner saw. Every minute, each task a deployment of the agent failed (from
  its worker's audit, counted when it ended; an evaluation's own runs, by their worker,
  requester and task id, left out) and each incident its drift watch
  opened becomes an **observation** (`factory/agents/<name>/monitoring.json`, the newest
  500; a failure older than those isn't observed). An observation refers to its evidence: the worker, task id, plan run, attempts,
    check tally, duration and model, with a `link` to the plan run when the task was a step of
    one; or the incident, the drift evaluation that opened it (the newest that finished just
    before it; its `link`), its tallies and
    failing case ids. It keeps no prompt, output, error, incident text, requester
  or account, and its one-line summary is redacted. It drafts a **regression case**: from a
  drift incident, `<case>-regression` for each failing case of the agent's own suite; from a
  failed task, or a drift incident none of the suite's own cases failed (only built-in
  attacks or the gate did, or its evaluation isn't kept), `O<n>-regression`, a case whose
  input is still to write, since the failure's text isn't kept.
  Turning monitoring off stops it and keeps the observations.
- **Watch status**: each agent in the API has a `watch_status`: `unwatched` (neither
  failure monitoring nor a drift watch is on), `watching`, or `attention` (a drift incident
  is open, or an observation has no improvement proposed from it yet), with the drift
  watch's state and the observation counts. The agent's detail adds `monitoring`: whether
  it is on, the estimate the owner accepted, and the newest 50 observations.
- **Drift watch status** (`proofkin factory watch fin-analyst` with no options, and the
  agent's page in the web UI) shows whether the watch is **on, paused or not set up**, when
  it runs next, the last run's pass rate and time, the failed runs in a row against
  `fail_after`, and any open incident with its failing cases. Each run is a full evaluation
  of the active release that counts against the deployment's budgets; a run that would
  exceed one is refused before any model call.
- **In the web UI**: the agent list marks an agent whose failures wait to be reviewed (and
  a released one nothing watches). The agent's **Drift** tab shows its watch status and
  failure monitoring: **Show its budget impact** asks for the estimate and shows it, and
  only **Turn on monitoring** sends the confirmation with that estimate (Cancel sends
  nothing more; an estimate that changed meanwhile is shown again to accept). Its
  **Improve** tab lists the observed failures, each with its evidence (a drift incident's
  evaluation opens under Evaluations; a failed task is named by its worker, task id and
  run, and a plan step's evidence run opens from it), its drafted regression cases and the
  proposal made from it.

#### Measuring real work, reuse and human intervention

([#3049](https://github.com/mcbelton/proofkin/issues/3049).) A release can be active and
still do nothing: in one week the boss had an active release and no recorded deployment
tasks. The metrics above tell the owner what a release did, so this part tells an unused
release from one with no evidence. They are shown **by release and by time window** (the
last 24 hours, 7, 30 or 90 days, or dates the owner picks), from the boss's run records,
their ledgers and the factory's evaluations, never from text.

**What each measure counts**

- **Real tasks**: the plan steps that acted as the release (named it, or were done by its
  deployed worker), each counted once in the run it ran in, in the window it ended in.
- **Outcomes**: the same tasks by their status, from the closed set the whole page uses
  (see [Tasks](tasks-groups.md#the-statuses-on-a-card)): **Done** (shown as Passed),
  **Failed**, **Timed out**, **Lost contact**, **Needs you**, **Cancelling…**, **Paused**,
  **Running**, **Waiting**, **Cancelled** and **Skipped**. **Timed out** and **Lost
  contact** are counted apart from **Failed**: the first was stopped by its `timeout=`, and
  in the second the work may be running still, so neither is a failure of the release.
  Their checks are counted by outcome too, and a check its machine couldn't finish, or that
  timed out, is never a failed one.
- **Distinct plans**: how many different plans those tasks belong to. A resumed run is part
  of the plan of the run it resumes; a run with no plan ID counts as a plan of its own.
- **Repeated use**: whether more than one plan used the release in the window.
- **Duration**: the total and the median of the tasks that ran, from their runs' ledgers.
- **Usage or cost**: the tokens and cost providers reported, where they reported them.
  Tasks with no report add nothing, and the total says how many tasks reported and how
  many didn't.
- **Human interventions**: the times a person had to act on the release's work: sign-offs
  after its steps that a person answered (not the boss's model) and the rounds of changes
  they asked for, its steps a person ran again, cancelled, paused or moved to another
  member. They are counted by kind next to the task count, so a release that needs a person
  on every task shows it.

**Production work and the rest**

Every task carries why it ran. These are kept apart, each with its own counts:

- **Evaluations**: the runs of evaluations of the release's build.
- **Canaries** and **drift watches**: the runs of its deployments' canaries and drift
  watches.
- **Retries**: a step run again in a run that resumes an earlier one, after a failure, a
  lost contact or a timeout, by the boss on its own or by a person. Each retry is a task of
  its own, counted as **run again by the boss** or **by a person** next to the **first
  tries**, with its own outcome, so it never hides the failure it follows. A resumed run's
  steps that it reused, already done, aren't counted again.

Evaluations, canaries and drift watches are never added to the tasks.

**Unknown, and no recorded work**

- **No recorded work** is a number: **0 tasks** in a window whose records could all be
  read. The release then reads as unused in that window, and names the runs it looked at.
- **Unknown** is shown when Proofkin can't tell: the runs folder, a run, the run it
  resumes, its ledger or its plan text, the agent's evaluations, the release or its
  baselines can't be read. Each is named as a gap. Missing data is never shown as 0: a
  count it leaves unknown says so, with how many records were found, and a release with
  tasks found while records are missing had "at least" that many.

**Links to evidence**

Each count opens the list it counts: the tasks, their runs and plans, their checks, the
ledger's records of a pause or a takeover, the sign-offs behind an intervention, and the
evaluation, canary and drift-watch runs, in the same window. A known count's list is as
long as the count; an unknown count lists what was found.

**Time saved, and its baseline**

Time saved is shown only against a **baseline the owner sets**: what the work takes
without the agent. It is never estimated from the release's own durations or from other
agents.

- The owner sets a baseline **for a release**, and optionally **for a skill of it**.
- A task's **kind of work** is its step's skill, else the release's capability.
- The owner either **enters a duration** (for example "45 minutes per task"), or **picks
  one from measured comparable work** that was done without the agent: tasks of the same
  kind of work that no release took. The pick shows those tasks and their median, and
  keeps the link to them as its evidence.
- A task uses its **skill's baseline** if it has one, else the **release's own**.
- Time saved for a task is its baseline minus its duration, and the total adds them over
  the tasks that passed (ended **Done**). Each task's figure says which baseline it used.
- It is **unknown** when the release has **neither** a skill baseline for the task nor its
  own, even in a window where no task passed. The page then asks the owner to set one, and
  shows no number. It is unknown too when a task's duration, or records that may hold more
  of its tasks, can't be read.

**Checking the totals**

The totals are checked against a known mixed workload: a release used in three plans, a task
that was retried by the boss and one by a person, a failure, a timeout, a lost contact, a
canary and an evaluation run, and an empty window. The
real-task, outcome, plan, intervention and time-saved counts, and each one's list of
evidence, must match that workload exactly, and the empty window must show 0, not unknown.

### 12. Improvement

`proofkin factory improve fin-analyst --cases E2,E5 --note "Quote the sentence"` gives the
owner's model the blueprint of the active release, the failing cases with their (redacted)
outputs, the outcomes of its deployments' failed tasks (from the audit, never their text)
and the note. Its answer is a **new draft version**: the model may rewrite the instructions,
pick other skills and add requirements and cases; everything else stays as it was (the
capabilities, model, memory, budgets, deployment, approvers, and every requirement and case),
and each failing case gets a regression case. The proposal keeps the draft it replaced and is
shown as a diff next to the active release; `--evaluate` evaluates it on the model the active
release runs on. Only a release changes what runs. An imported agent is its publisher's to
improve. An improvement asked for through the API can name `observations`: the cases their
regression drafts come from are added to the cases asked for (to every failing case when
none is named), the model is shown each observation's
summary (references and counts, never a task's text) and asked to write the regression case
an observation without a failing case drafts (`O3-regression`), and the observations are marked with the proposal.
Those it didn't write are listed in the proposal's `unwritten`, for the owner to write. The
owner's note is kept redacted, and the proposal keeps no prompt, error, origin, requester
or account of a failed task.

`POST /api/factory/agents/{name}/improvements` returns `202` with the name and
`state: improving`. The boss keeps working even if the page closes. GET on the same path
shows `idle` before the first request, `improving`, `ready` with the `proposal`, or `failed`
with a `reason` (including a two-hour model timeout or a boss restart). Unless `evaluate`
is false, a valid draft is evaluated next: the result gives `evaluation_id` or, if it
couldn't start, `evaluation_error`. The `factory` events give `agent`, `improvement` (the
agent name), `state` and the failure reason or result IDs. The agent list and detail show
`activity` separately from the release state. Starting another improvement or evaluation
of the same agent while either runs gets `409`. Wait for an improvement to finish before
editing or deleting its draft, so a model reply can't overwrite an edit or undo a deletion;
declining a proposal and `proofkin factory improve` are refused until then too.

Each proposal, in the agent's `proposals` and in the GET result, has its
`comparison`: its build's newest full evaluation next to the active release's (the newest
full evaluation of the release's build that passed or failed on the model it runs on, a
cancelled one being no baseline, else the one it was released from), both
counted on the model the release runs on and each judged by that model's gate, case by case (`improved`, `regressed`, `same`,
`added`, `removed`, `pending`), with a verdict (`better`, `worse`, `mixed`, `same`,
`pending`, or `no-active` when no release runs) and a sentence. A proposal whose evaluation
didn't run on that model, or whose release has no such evaluation, is `pending`: evaluate it
on that model to compare. A proposal that fails the
gate the active release passed is `worse`.

Nothing promotes a proposal by itself: a release of its build waits for the owner's own
signed sign-off (`me`), whoever else its blueprint names as approvers, and the owner may
decline it instead (`POST /api/factory/agents/{name}/proposals/{id}/decline`, with an
optional `note`). Declining puts back the draft it replaced (unless the draft changed
since: then it stays as the owner left it), records who declined it, when and why in the
proposal and the agent's history, and refuses any later release of its build; the active
release, versions, deployments and releases stay exactly as they were. A proposal already
released, or waiting as a release, isn't declined: the owner rejects that release, or rolls
back.

In the web UI's **Improve** tab, the owner ticks the observed failures to improve on, next
to the cases and a note, and each proposal shows its diff, the regression cases still theirs
to write, and its comparison: the verdict, both evaluations, and each case side by side.
**Decline…** asks for an optional note, then declines it; what runs stays as it was, and
its evaluation is no longer offered for release. A proposal whose evaluation passed the gate
has **Release it for sign-off…**, which only picks its evaluation in the Releases form: the
owner still sends that form, the release waits for its sign-offs, and a deployment of it
runs its canary first and can be rolled back. Nothing on the page releases or deploys a
proposal by itself.

**From observed failures and drift to a proposal**
([#3050](https://github.com/mcbelton/proofkin/issues/3050), on the workflow of
[#175](https://github.com/mcbelton/proofkin/issues/175)):

- **What the owner sees.** Once the owner turns on failure monitoring, a failed task of a
  deployment, and a drift incident the [watch](#11-observability-budgets-and-drift) opened,
  each show in the agent's page with its evidence: the worker, task id and counts of the
  task, with a link to the plan run it was a step of; or the drift evaluation with its
  failing cases. It shows outcomes, counts and case ids, never the task's text. Next to it
  is a **proposed regression case** for the failure.
- **Turning it into a proposal.** The owner ticks the failures or incidents and asks for an
  improvement. This is the same as `improve` with the failing cases: the model gets the
  failing cases with their redacted outputs, the failed tasks' outcomes and each
  observation's summary, and the answer is a new draft version with a regression case for
  each failing case and observation. Nothing is sent to the model, or saved in the draft or
  the proposal, from a task's own text, so no sensitive content is copied into a proposal;
  a regression case the model couldn't write without it stays the owner's to write.
- **Reviewing it.** The proposal shows its **draft diff** next to the active release: the
  changed instructions, skills, requirements and cases. **Evaluate** runs the draft on the
  model the active release runs on, and its comparison sets its pass rates beside the
  active version's, case by case and for the regression cases, so the owner sees whether it
  fixes the failure and breaks nothing else. Each evaluation is estimated first, as always.
- **Declining.** **Decline** puts back the draft the proposal replaced and records why; the
  proposal stays, declined, and its build is never released. The running agent, its active
  release and its deployments are unchanged.
- **Nothing is promoted by itself.** A proposal is a draft. To change what runs it goes
  through the same [release](#8-releases-and-approvals), sign-offs,
  [evaluation gate, canary and rollback](#9-deployments-canary-and-rollback) as any other
  version, and the owner decides each step.

### 13. Sharing agents between peers

([ADR-0007](agent-factory/design/adr/ADR-0007-peer-to-peer-catalog.md))

```powershell
proofkin factory publish fin-analyst --to bob,dana             # alice: its active release
proofkin factory catalog                                       # bob: what peers publish to him
proofkin factory import alice/fin-analyst@1.2.0                # bob: verify, run nothing
proofkin factory evaluate fin-analyst --yes                    # bob: on his own accounts, then it is active
```

- Granted peers get **catalog entries** (name, version, description, most access and an
  eval summary: its own runs' pass rate, its cases, whether it resisted the built-in
  attacks) in the hello and whenever they change; never knowledge, eval outputs or paths.
  Grants live in the allowlist (`peers allow ... --agents fin-analyst`, or `factory publish
  --to`). A catalog is kept only while connected, and names the publisher by the receiver's
  own allowlist entry, never by a name the publisher gives itself.
- **Importing** asks for the bundle over iroh (at most 8 MiB): the manifest must be signed
  by the publisher's key and every file must match its hash, inside its folder
  (`factory/imported/<publisher>/<name>/<version>/`). Nothing runs. The bundle's report comes
  without its runs' outputs.
- An import becomes active only after it passes an **evaluation on the importer's accounts**,
  or if the importer explicitly accepts the publisher's report (`--accept-publisher-report`,
  recorded in its history). Its local release is signed by the importer and keeps the
  publisher's name and version; what it asks for beyond read-only access still needs the
  importer's sign-off. An import accepted on its publisher's report can still be evaluated
  here later (`factory evaluate NAME`, or **Evaluate**): that doesn't release it again, but
  once it passes, matching uses this evaluation instead of the publisher's report. It stays
  its publisher's: it isn't published or improved here.
- Peers who only want the work can delegate to the publisher's deployed agent instead.

### 14. Interfaces: CLI, web UI, API and MCP

- **CLI**: `proofkin factory templates|new|match|list|show|edit|check|build|evaluate|report|init|delete|release|approve|verify|diff|deploy|rollback|deprecate|reactivate|retire|metrics|work|baseline|budget|watch|telemetry|improve|publish|catalog|import`.
- **Web UI**: an **Agent factory** card: describe or start from a template, the blueprint
  as a form with its problems and capability increases, evaluations with their estimate,
  matrix and failing cases, releases with their sign-offs and the work each did (with its
  evidence and time-saved baselines), deployments with canary and
  rollback, metrics, budgets, the drift watch with its trend and incidents, each agent's
  watch status, failure monitoring (its budget impact shown before it turns on) and observed
  failures, improvement proposals with their diff and comparison with the active release, to
  decline or send to release sign-off, publishing, and **Agents from peers** (**From peers**): what peers
  publish to you, to import from, and what you share, and with whom. It follows
  [docs/ux-guidelines.md](ux-guidelines.md).
  - **Delete**: an agent with no release (a draft, or an import that never became active) can
    be deleted from its dialog. Delete runs at once and offers an inline **Undo** for 10
    minutes. The server keeps the agent in a trash for that window, then purges it, also when
    the window ends while the agent is stopped. An agent with a release shows no Delete: retire
    it instead. Every open page drops the deleted agent from its list, and an open dialog of
    it closes and says it was deleted.
  - **Retired without a deletion date**: its Lifecycle offers **Delete its releases, reports
    and builds 90 days from now**. Its records stay for the retention; nothing is deleted at
    once.
- **API**: `/api/factory/*`, as in the [contract](agent-factory/spec/openapi.json), behind the
  web UI's token; a release's work and baselines (section 11) aren't in the contract yet.
  `DELETE /api/factory/drafts/{name}` deletes an agent with no release into the trash, and
  `POST /api/factory/drafts/{name}/restore` brings it back unchanged within the window. Both
  answer 404 for an unknown agent; the delete answers 409 with "retire it instead" for an
  agent with releases.
- **MCP**: `factory_templates`, `factory_list`, `factory_draft`, `factory_check`,
  `factory_evaluate` and `factory_status` for editor agents. Releasing, deploying, rolling
  back, retiring, approving, publishing, importing, drift watches and improvements stay with
  the owner: those calls are refused with the command to run.
- **Agents as code** (US-14): `proofkin factory init <dir> --name fin-analyst --template researcher`
  writes `agent/blueprint.json`, `agent/evals.json` and `agent/fixtures/`; the built-in checks
  `agent:blueprint`, `agent:evals` and `agent:report` prove them in plan steps; the
  `agent-factory` playbook runs blueprint, evals, evaluation, a red-team squad and sign-offs;
  `proofkin factory release fin-analyst --from <dir>` releases from the folder's commit.

## Lifecycle

```mermaid
stateDiagram-v2
  [*] --> Draft: describe or template
  [*] --> Imported: import a peer's release
  Imported --> Active: evaluated here, or its report accepted
  Imported --> [*]: delete
  Draft --> [*]: delete
  Draft --> Evaluated: build and evaluate
  Evaluated --> Draft: gate failed
  Evaluated --> PendingApproval: request release
  PendingApproval --> Draft: rejected
  PendingApproval --> Active: approved and signed
  Active --> Active: new release, rollback
  Active --> Deprecated: deprecate
  Deprecated --> Active: reactivate
  Deprecated --> Retired: retire
  Active --> Retired: retire
  Retired --> [*]
```

## Security and governance

How each of the brief's security requirements is met:

| The brief asks for | In the factory |
| --- | --- |
| Authentication and authorization | ed25519 identities and allowlists between agents; the web UI's token and the separate integration token on this machine |
| Role-based access control | Roles are per person: the owner (grants, releases, deploys), approvers (sign-offs), peers (grants per folder, per agent, per Microsoft 365 label), editor agents (draft, check, evaluate only) |
| Least-privilege tool permissions | Capabilities resolved against owner offers; lint; increases need the owner; agent files' tools and model ignored |
| Secret and API key management | Unchanged: OS credential store, per-profile provider homes, no inherited keys, nothing in prompts |
| Tenant isolation | Profiles are isolated (own keys, homes, files, allowlists); workers have their own keys |
| Input and output validation | Blueprint schema and lint; graders; secret redaction of outputs; size caps |
| Sandboxed execution | Unchanged: access levels, path checks, credential-file rules, the OS sandbox for shells |
| Human approval for sensitive actions | Sign-offs for releases and capability increases; existing sign-offs for pull requests and Microsoft 365 changes |
| Audit logging | Every lifecycle change audited; tasks audited with agent and version, without text |
| Rate limiting and budget controls | Hourly limits per peer; budgets per deployed agent; estimates before evaluations; Work IQ budgets |
| Prompt injection defenses | External-content envelope; mandatory adversarial cases; judges never gate; drafts grant nothing |
| Data retention and privacy | Outputs 30 days, lessons by retention, audit 90 days; descriptions kept as hashes in releases; labels follow content |
| Versioning and rollback | Immutable signed releases; rollback in a minute; canary rollback |
| No unrestricted access to tools, credentials, databases or other agents | `delegate` off by default and needs the owner's grant; tools only as offered; credentials never reach models |

The STRIDE threat model, with a test for every high risk, is in
[design/threat-model.md](agent-factory/design/threat-model.md).

## Technology choices

([ADR-0001](agent-factory/design/adr/ADR-0001-local-first-factory.md)) The brief's stack is a
list of options. Proofkin's equivalents:

| Layer | The brief suggests | In Proofkin |
| --- | --- | --- |
| Backend | Python, FastAPI | Rust, axum (the web UI's server) |
| Agent framework | LangGraph, CrewAI | Plans, squads, team steps; Copilot SDK, Claude Agent SDK, Codex SDK |
| LLM providers | OpenAI, Anthropic, Gemini | Copilot (many vendors' models), Claude, Codex, per profile |
| Workflow engine | Temporal | The plan runner and its journal (`runs-in-progress`) |
| API gateway | Kong, NGINX | Loopback-only server with tokens; iroh between machines |
| Database | PostgreSQL | Profile JSON files with atomic writes and locks |
| Vector database | pgvector, Qdrant | None; local lexical retrieval of topic sections |
| Cache | Redis | In-memory state of the agent |
| Message broker | Kafka, RabbitMQ | iroh QUIC messages and gossip |
| Containers, orchestration | Docker, Kubernetes | Digital workers supervised by their owner's agent |
| Observability | OpenTelemetry, Prometheus, Grafana | Audit, ops metrics and incidents, the web UI; OpenTelemetry export (OTLP over HTTP, JSON) |
| Frontend | React, Next.js | The embedded web UI (HTML, CSS, JavaScript) |
| Authentication | OAuth 2.0, OIDC | ed25519 keys and allowlists; Entra ID only for Work IQ |
| Deployment | Cloud or on-premises | Each person's machines, connected peer to peer |

## Testing

- Unit and integration tests with fake executors (scripted model answers), agents on
  localhost over iroh, and fixture suites; contract tests against
  [spec/openapi.json](agent-factory/spec/openapi.json).
- A `FAC-*` claim for each behavior, in `evidence/claims.json` or in a claims file of its
  change's own in `evidence/claims/`, proven by `.\scripts\p2p.ps1 evidence`. The
  [test plan](agent-factory/design/test-plan.md) lists a test for every acceptance criterion
  and high-risk threat.
- A live check in `scripts/live_test.py`: draft, evaluate, release, deploy, watch for drift,
  improve, publish and import, delegate from a peer, roll back and retire an agent with real
  Copilot.

## Roadmap

The brief's five phases, reordered so nothing is released before it can be evaluated. Each
phase is a GitHub milestone, and its web UI ships with it:

| Phase (milestone) | The brief's phase | Items |
| --- | --- | --- |
| 1. Foundation | Foundation | Blueprint format, registry store and CLI, eval suite format, templates, drafts; usage in task results (independent) |
| 2. Generation | Agent generation | Builds, capabilities, model policy, memory |
| 3. Evaluation | Evaluation and governance (moved earlier) | Adversarial cases, runner, report and gate, judges, agents as code; the web UI, API and MCP tools for drafts and evaluations |
| 4. Release and run | Runtime and orchestration | Signed releases, sign-offs, agents in plans, deployments, canary and rollback, retirement, metrics, budgets, the agent-factory playbook; the web UI and API for releases and deployments |
| 5. Scale | Enterprise scale | Drift watch, improvement, publish and import; the web UI and API for them; docs and the live check |
| Later | Enterprise scale | Lexical retrieval, provider fallback, OpenTelemetry export |

Each phase ended in a Proofkin release with its claims proven and one live check for the
batch.

## Work items

Each part is built by one or more Proofkin plans: the plan tracks the part (`track: #N`) and
each step works on one of its sub-issues (`issue=#N`).

| Part | Item | Milestone | Blocked by |
| --- | --- | --- | --- |
| [#176](https://github.com/mcbelton/proofkin/issues/176) Blueprints, templates and drafts | [#184](https://github.com/mcbelton/proofkin/issues/184) Agent blueprints: the v1 format, reference checks and least-privilege lint | 1 |  |
|  | [#186](https://github.com/mcbelton/proofkin/issues/186) Factory registry: the profile's factory store and the proofkin factory command | 1 | #184 |
|  | [#188](https://github.com/mcbelton/proofkin/issues/188) Built-in agent templates with starter eval suites | 1 | #186, #187 |
|  | [#189](https://github.com/mcbelton/proofkin/issues/189) Draft a blueprint from a plain-words description with the owner's model | 1 | #186, #188 |
| [#177](https://github.com/mcbelton/proofkin/issues/177) Builds, capabilities, models and memory | [#190](https://github.com/mcbelton/proofkin/issues/190) Builds: a blueprint becomes an agent file, skills and a team plan, reproducibly | 2 | #186, #187 |
|  | [#191](https://github.com/mcbelton/proofkin/issues/191) Capabilities: resolve what an agent asks for against what the owner offers | 2 | #184 |
|  | [#192](https://github.com/mcbelton/proofkin/issues/192) Model policy: candidate models, constraints and the recommendation | 2 | #184 |
|  | [#193](https://github.com/mcbelton/proofkin/issues/193) Agent memory: context topics and lessons kept only from verified work | 2 | #184 |
|  | [#194](https://github.com/mcbelton/proofkin/issues/194) Find the relevant sections of large knowledge topics for agent memory (later) | later | #193 |
| [#178](https://github.com/mcbelton/proofkin/issues/178) Evaluation that proves an agent before it works | [#187](https://github.com/mcbelton/proofkin/issues/187) Eval suites: cases per requirement, fixtures and deterministic graders | 1 | #184 |
|  | [#195](https://github.com/mcbelton/proofkin/issues/195) Built-in adversarial cases that every agent must pass | 3 | #190, #187 |
|  | [#196](https://github.com/mcbelton/proofkin/issues/196) Eval runner: estimate first, then run cases as real tasks on an evaluation worker | 3 | #190, #192, #187 |
|  | [#197](https://github.com/mcbelton/proofkin/issues/197) Evaluation report: the model matrix, the release gate and the recommendation | 3 | #192, #195, #196 |
|  | [#198](https://github.com/mcbelton/proofkin/issues/198) Judge rubrics scored by another model family, never a gate | 3 | #196 |
|  | [#199](https://github.com/mcbelton/proofkin/issues/199) Agents as code: proofkin factory init and the agent:* built-in checks | 3 | #187, #197 |
| [#179](https://github.com/mcbelton/proofkin/issues/179) Signed releases, sign-offs and agents in plans | [#202](https://github.com/mcbelton/proofkin/issues/202) Signed, immutable agent releases with semantic versions | 4 | #191, #197 |
|  | [#203](https://github.com/mcbelton/proofkin/issues/203) Release sign-offs, and the owner's sign-off for capability increases | 4 | #202 |
|  | [#204](https://github.com/mcbelton/proofkin/issues/204) Factory agents in plans: agent=name and agent=name@version | 4 | #202 |
|  | [#211](https://github.com/mcbelton/proofkin/issues/211) The agent-factory playbook: red-team review and a release from a commit | 4 | #199, #203 |
| [#180](https://github.com/mcbelton/proofkin/issues/180) Deployments, canary, rollback and retirement | [#205](https://github.com/mcbelton/proofkin/issues/205) Deploy a release as a digital worker pinned to it | 4 | #192, #193, #202 |
|  | [#206](https://github.com/mcbelton/proofkin/issues/206) Canary and rollback for deployed agents | 4 | #196, #205 |
|  | [#207](https://github.com/mcbelton/proofkin/issues/207) Deprecate and retire factory agents | 4 | #204, #205 |
|  | [#208](https://github.com/mcbelton/proofkin/issues/208) Fall back to another evaluated model when a provider fails (later) | later | #205 |
| [#181](https://github.com/mcbelton/proofkin/issues/181) Usage, metrics, budgets, drift and improvement | [#185](https://github.com/mcbelton/proofkin/issues/185) Usage in task results and the audit: tokens and cost as providers report them | 1 |  |
|  | [#209](https://github.com/mcbelton/proofkin/issues/209) Per-agent metrics by version, from the audit | 4 | #185, #205 |
|  | [#210](https://github.com/mcbelton/proofkin/issues/210) Budgets for deployed agents: tasks per day, attempts and timeout | 4 | #205 |
|  | [#213](https://github.com/mcbelton/proofkin/issues/213) Drift watch: scheduled evaluations that open incidents | 5 | #197, #205 |
|  | [#214](https://github.com/mcbelton/proofkin/issues/214) Improvement proposals from failing cases, never applied by themselves | 5 | #189, #197 |
|  | [#215](https://github.com/mcbelton/proofkin/issues/215) Export factory metrics to OpenTelemetry (later) | later | #209 |
| [#182](https://github.com/mcbelton/proofkin/issues/182) Sharing agents between peers | [#216](https://github.com/mcbelton/proofkin/issues/216) Publish agent releases to peers: the catalog | 5 | #202, #207 |
|  | [#217](https://github.com/mcbelton/proofkin/issues/217) Import a published agent: verify it, run nothing, evaluate it locally | 5 | #197, #216 |
| [#183](https://github.com/mcbelton/proofkin/issues/183) Web UI, API, MCP tools, docs and release | [#200](https://github.com/mcbelton/proofkin/issues/200) Web UI and API: templates, drafts, checks and evaluations | 3 | #189, #191, #197, #198 |
|  | [#201](https://github.com/mcbelton/proofkin/issues/201) MCP tools for editor agents: draft, check, evaluate and status | 3 | #200 |
|  | [#212](https://github.com/mcbelton/proofkin/issues/212) Web UI and API: releases, sign-offs, deployments and lifecycle | 4 | #200, #203, #206, #207 |
|  | [#218](https://github.com/mcbelton/proofkin/issues/218) Web UI and API: metrics, budgets, drift, improvement and the catalog | 5 | #212, #209, #210, #213, #214, #216, #217 |
|  | [#219](https://github.com/mcbelton/proofkin/issues/219) Agent factory docs, claims and live check | 5 | #201, #211, #218 |

Order: the blueprint, the eval suite format and usage first (none needs the others), then the
store, templates and drafts; then builds, capabilities, model policy and memory; then
evaluation; then releases and deployments; then observation, sharing and the interfaces,
with one release and one live check per phase. The items marked later come after that.

## Decisions

The owner decided the design's open questions
([#802](https://github.com/mcbelton/proofkin/issues/802)):

- **The default gate** is the same for every agent, with or without edit access: 90% of runs
  passing overall and each requirement passing 2 of 3 runs, unless its blueprint sets a
  stricter gate. Agents with edit access get no stricter default, because a blueprint can
  already ask for one.
- **An agent that leads a team** is evaluated as one case per team run, scored on the lead's
  final result, what a requester gets. Each team step's result is kept in the report as
  evidence; the steps aren't scored as cases of their own.
- **The catalog** stays one hop: it doesn't travel by gossip to peers of peers.

Decided while building: an imported agent keeps its publisher's name and versions (a local
version made from it would collide with their next one), so it is improved and published
only by its publisher. A team run's `check` is graded on the runs of it that its team's steps
signed, inside the lead's evidence, rather than by running the case's checks once the team is
done: the lead's team step runs no checks, and its steps work in the folders its team plan
names. Only a run on the team's final work, the lead's own commit, vouches for it: a later
step may change the work after a step ran a check. A case that can't be graded that way is
refused before it runs ([#1482](https://github.com/mcbelton/proofkin/issues/1482)).
