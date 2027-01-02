# Model picks for plan steps

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

Issue [#2269](https://github.com/mcbelton/proofkin/issues/2269). A plan's steps mostly ran on
one model and effort, the plan's `model:` and `effort:`: docs steps, a two-line version
bump's check and claims-only fixes ran on the strongest model like code steps, at 15 premium
requests a session. The [plan drafter](plans.md#drafting-a-plan-with-a-model) now gives
each model step the model, reasoning effort and context window its kind of work needs,
picked from what the members of its target offer. A repository's plan conventions can give
kinds of work the owner's own model and effort (`models:`), which hold over the picks
([The owner's models](#the-owners-models)). The plan check refuses a step whose model or
effort no member of its target offers, and shows each model step's model, effort and premium
requests before the plan starts ([What the plan check holds](#what-the-plan-check-holds)).
A pull request step's CI-fix and review rounds pick their own model and effort by what each is
about, within the repository's `models:` ([Pull request rounds](#pull-request-rounds)).

## What the drafter is told

Its prompt has a **Models** section with:

- **The policy** below, in words.
- **Each model the connected peers offer**, by provider: what a session on it costs (the
  premium requests Copilot counts for it, or the provider's own price for Claude and Codex,
  which list no models), the reasoning efforts it takes and its context windows, as its
  provider lists them, and what it is good for.
- **Each target**: each connected peer (a digital worker too), `#any`, and each squad with a
  member connected, by provider: the models its members let its steps ask for (their
  accounts' lists, or where they list none the models their owners allow), their defaults,
  the reasoning efforts they allow and whether they allow the largest context window. Then
  the policy's pick there for each kind of work, as the options to write on a step:

  ```text
  - @w1, #any, #devboxes using copilot: models claude-haiku-4.5, claude-opus-5.5, claude-sonnet-5.5; defaults model=claude-sonnet-5.5 effort=medium; any reasoning effort; context windows max and default
    - mechanical: model=claude-haiku-4.5 effort=low
    - docs: model=claude-sonnet-5.5 effort=high context=default; a large context: context=max
    - code: model=claude-opus-5.5 effort=high context=default; a large context: context=max
    - design: model=claude-opus-5.5 effort=max context=default; a large context: context=max
  ```

  Targets whose members offer the same share a line. What peers say of their models is
  external content, like all they say of themselves.

The drafter writes each model step's own `model=`, `effort=` and `context=` from its target's
picks, or for a step in a folder whose plan conventions give its kind of work a model or an
effort, from those ([The owner's models](#the-owners-models)), unless your goal or note names
a model or an effort, which holds. It writes a plan's `model:` and `effort:` lines only when
you ask for one model for all its steps.

## The policy

| Kind of work | Model | Effort |
| --- | --- | --- |
| `mechanical`: a version bump, a rename, a claims file fix | the smallest capable model | low |
| `docs`: documentation only | claude-sonnet-5.5, else a mid model | high |
| `code`: code, web UI and tests | the strongest coding model | high |
| `design`: cross-cutting design, and security or privacy reviews | the strongest model | max |

A step with a large context (big diffs, many files) runs on `context=max`, its model's
long-context tier, where the model offers one (Copilot lists them, such as `long_context`
with a 1M-token window); any other step on `context=default`, the normal window, which costs
less. One Copilot model run stops after an hour of work, and its step goes on only in
another attempt: a step expected to need more than an hour of its model's time is split
into smaller steps, or gets `attempts=3` (with its `verify=`).

## How a pick is made

A pick takes only what the step's target offers: a model a member's account lists (Copilot),
or its owner allows (Claude and Codex list none), with an effort and a context window the
settings of a member that offers it allow.

- **How strong a model is**: Proofkin tells it from the model's name: `haiku`, `mini`, `nano`,
  `flash` and `lite` models are small, `sonnet` ones mid and `opus` ones strong. Any other is
  small with a multiplier under 1, strong with 1 or more, and not known where its provider
  lists none. Of one family's versions, only the newest counts for every pick but the
  smallest: `claude-opus-4.5` over `claude-opus-4.1`, whatever each costs.
- **The smallest capable model**: of the smallest class, the cheapest (a cost not listed
  counts as the most), one that takes the effort first, then the newest.
- **The strongest model**: of the strongest class, the costliest, then the newest. Among
  equals, code goes to a model tuned for code (`codex` in its name), design to a general one.
- **A model the policy names** (docs: claude-sonnet-5.5): where the target doesn't offer it,
  the cheapest mid model, else the cheapest of the least class above the small ones, else the
  strongest small one. A member whose owner allows any model and whose provider lists none
  takes the named model where its provider runs it (Claude runs Anthropic's, Codex OpenAI's);
  for the other kinds, its default model runs.
- **The effort**: the usual one where the model takes it and a member allows it, else the
  nearest below (the least, where none is below), and none for a model that takes no effort.
- **The context window**: `default` or `max` only for a model whose provider lists a
  long-context tier with its size, and `max` only where a member allows it.

A pick that isn't the usual says why, e.g. *design: model=claude-sonnet-5.5 effort=high (max
effort isn't offered for it here)*.

## The owner's models

A repository's [plan conventions](plan-conventions.md#the-owners-models) can give kinds of
work their own model, reasoning effort or both, for the steps in its folders:

```markdown
---
models: docs claude-sonnet-5.5 high, mechanical gpt-5-mini low, design max
---
```

They hold over the policy's picks: the drafter is told them in the folder's part of its
**Plan conventions** section, and its **Models** section says that a folder's `models:` hold
over the picks there. A step takes its kind's options and keeps the pick's others (its
`context=`, and its model where `models:` gives only an effort). What the owner names holds
over them in turn: a model or effort in the goal, a plan's `model:` and `effort:`, and a
step's own `model=` and `effort=`. The plan check warns of a model step in the folder that
names neither, in a plan that names neither, with a fix for each kind of work, unless its
agent (`agent=`) sets a model, which the step then runs on.

## Pull request rounds

A pull request step's CI-fix and review rounds each pick their model and reasoning effort by
what the round is about, as the policy picks a step's by its kind of work, among the models
the peer running the round offers: those its account lists (Copilot), or its owner allows
(Claude and Codex), with an effort its owner allows.

| Round | Kind of work | Model and effort |
| --- | --- | --- |
| A CI fix of the claims alone: each check it fixes failed on CI's claims gate alone ([the claims gate](ci-fix-logs.md#a-failure-of-the-claims-gate-alone)) | `mechanical` | the smallest capable model, at low |
| A CI fix of any other failure, such as a build's or a test's | `code` | the strongest coding model, at high |
| A review round whose threads are all on the claims files (`evidence/claims.json`, `evidence/claims/*.json`) | `mechanical` | the smallest capable model, at low |
| A review round whose threads are all on documentation (`.md`, `.markdown`, `.mdx`, `.rst`, `.adoc`, `.asciidoc`), the claims files aside | `docs` | claude-sonnet-5.5, else a mid model, at high |
| A review round with a thread on any other file, or on none | `code` | the strongest coding model, at high |

- **The repository's `models:`** ([The owner's models](#the-owners-models)), as the round's
  checkout of the pull request has them, hold over the policy for the round's kind of work:
  their model where the peer offers it, else the policy's pick, and their effort as the
  model takes it. Conventions that can't be read, or a `models:` that is left out for a bad
  value, count as none, and the round's report says why. A plan's `model:` and `effort:` don't apply to a pull request step, nor to its rounds.
- **Where the peer doesn't offer the usual pick**, the round takes the nearest it offers, as a
  step does ([How a pick is made](#how-a-pick-is-made)). Where the peer lists no model to pick
  among, as Claude and Codex list none, it runs the model the policy or `models:` names where
  its provider runs that model, else its default model, at the picked effort.
- **The round's report**, its comment on the pull request, names the model that ran, the
  effort and why, then why the pick isn't the usual one where it isn't: *Model: `gpt-5-mini`
  (copilot), low reasoning, picked for a fix of the claims alone (mechanical work).*, or *Model:
  `claude-haiku-4.5` (copilot), medium reasoning, picked for review comments on documentation
  (docs work, by the plan conventions' `models:`).*

A round runs on its model's normal context window (`context=default`) where its provider lists
a long-context tier for that model, as a step without a large context does; a task that names
no window would run on the largest its peer allows. A merge's conflict resolution, and the fix
after it when the merge breaks a check, run on the peer's own defaults.

## The shell a Copilot model runs commands in

Whatever model a step picks, on Windows its Copilot shell is PowerShell 7 with Node.js and Python
beside it ([#4895](https://github.com/mcbelton/proofkin/issues/4895),
[#4894](https://github.com/mcbelton/proofkin/issues/4894)). Both `python` and `python3` work in
it, with the standard library only ([which Python that is, how it is checked and its
license](install.md#python)). When no Python can run, the model is told once, at the start:
*Python can't run in your shell here; use PowerShell 7*. What the sandbox may read and run of these
tools is in the [security model](security-model.md#the-shell-sandbox-full).

## What the plan check holds

- **A model or effort no member offers is refused.** The check refuses a model step whose
  model or reasoning effort, its own or its plan's (or its agent's model), no member of its
  target offers: a model a member's owner doesn't allow or its Copilot account's model list
  doesn't have (an empty list has none), an effort its owner doesn't allow, or a model and an
  effort that no one member offers together. Each member's reason is named:
  *model=claude-opus-5.5 would be refused for copilot: w1's copilot model list doesn't have
  it; w2 allows only gpt-5.5*. A member whose model list isn't known may run any model its
  owner allows. An effort a member allows but its model doesn't take still runs, at the
  nearest the model takes.
- **What each model step runs on and costs shows before the plan starts.** Under the plan,
  after the check's problems, the plan's total, then each model step's model and reasoning
  effort as they resolve (its own, its plan's, its agent's model, else the default of the
  members it may go to where they agree, and for the effort the model's own) and the premium
  requests a session on its model costs, as their Copilot accounts list it, up to its
  attempts:

  ```text
  In all: about 17 premium requests, up to 47 with every attempt, not counting step ask
  fix: claude-opus-5.5, high reasoning: 15 premium requests, up to 45 in 3 attempts
  docs: claude-sonnet-5.5, high reasoning: 1 premium request
  bump: gpt-5-mini, low reasoning: no premium requests
  tidy: claude-sonnet-5.5, high reasoning: 1 premium request
  ask: claude-opus-5.5 on claude, high reasoning: claude's own price
  ```

  The total doesn't count a step whose model no member lists with its cost, nor a provider
  with its own price (Claude, Codex), nor a pull request step's review and CI-fix rounds. It
  shows in Plan mode and the plan editor, on the Develop screen's plan request and on New from
  an idea's first plan; `/api/plans/check` and the MCP `check_plan` tool return it as
  `estimate`, and the console's `/plan` prints it.

Tests: `lib::models::policy::each_kind_of_work_gets_its_usual_model_and_effort_where_the_target_offers_them`,
`lib::models::policy::a_kind_whose_usual_model_or_effort_isnt_offered_gets_the_nearest_the_target_offers`,
`lib::models::policy::members_that_list_no_models_get_the_usual_one_by_name_where_their_provider_runs_it`
and `lib::plan_draft::the_drafter_is_told_each_targets_models_efforts_contexts_and_costs_and_the_picks_there`;
for the owner's models and the plan check,
`lib::plan::conventions::models_give_kinds_of_work_their_own_model_and_effort_and_refuse_what_they_cant_use`,
`lib::plan::conventions::a_plans_or_steps_own_model_or_effort_holds_over_models_and_one_naming_neither_is_warned`,
`lib::plan_draft::the_drafter_takes_a_folders_models_over_the_picks_and_the_owners_own_over_both`,
`lib::plan::checking::a_step_whose_model_or_effort_no_member_of_its_target_offers_is_refused`,
`lib::plan::estimate::each_model_step_says_its_model_effort_and_premium_requests_and_the_plan_its_total`
and `ui::the_plan_check_shows_each_model_steps_model_effort_and_premium_requests_and_the_total`;
for pull request rounds,
`lib::pulls::round_model::a_ci_fix_picks_a_light_model_when_only_the_claims_failed_and_a_strong_one_for_a_build`,
`lib::pulls::round_model::a_review_round_picks_by_the_files_its_threads_are_on`
and `lib::agent::pull_rounds::ci_fix_and_review_rounds_run_on_the_model_their_work_picks_among_what_the_peer_offers`.
