# Accounts and profiles

Each agent runs under a **profile**: `--profile <name>`, default the agent's `--name`. A
profile is a private identity:

```text
%USERPROFILE%\.proofkin\profiles\<profile>\     (or $PROOFKIN_HOME/profiles/<profile>)
  profile.json   how each provider is signed in (no secrets)
  copilot\       COPILOT_HOME for this agent's own Copilot CLI instance
  claude\        CLAUDE_CONFIG_DIR for this agent's own Claude instance (+ its login)
  codex\         CODEX_HOME for this agent's own Codex instance (+ auth.json)
  tasks.json     the web UI's latest 200 tasks, kept across restarts
  runs-in-progress\  the web UI's plan runs in progress, so they go on after a restart
  next-task-id   the next id for the tasks this agent gives peers (ids go on after a restart)
```

Profiles in the default profiles folder, including those under `PROOFKIN_HOME` or from
before the rename, store tokens, API keys and identity keys in the OS credential store
(Windows Credential Manager, macOS Keychain, Linux Secret Service) when available. They
use service `proofkin` (suffixed with `:<PROOFKIN_HOME>` when that names another folder
than the default home) and entries such as `<profile>/<provider>` and `<profile>/identity`.
`PROOFKIN_HOME` naming the default home (`~/.proofkin`), as the sign-in service does, uses
service `proofkin` too; keys a run that named it kept under `proofkin:<home>` are still
found and copied there. A profile in use (with peers, tasks or an invite) whose identity
key isn't found doesn't start under a new identity: the agent refuses to start and names
the entries it looked for. Only a new profile gets a new key.

For profiles opened in other folders, when no OS credential store is available, or when
`PROOFKIN_SECRET_STORE=file` is set, secrets
are kept in owner-only files (`0600`) in `<profile>\secrets\` instead; `proofkin doctor`
shows which store is used. The allowlist is `<profile>\peers.json`.

`PROOFKIN_SECRET_STORE=keyring` forces the OS credential store. A profile outside the
default profiles folder then uses a service scoped to its folder, not the service of
the default profiles.

A connected repository uses a gh auth account, or a token kept only in the OS credential
store, and its account must reach the repository before it is kept or used; see
[Repository accounts](repository-accounts.md). **Settings › GitHub and the tracker ›
Repository accounts** and **Repository trackers** show each repository's account and tracker,
and change them. A repository on Azure Repos uses an
`az login` account or an Azure DevOps token, and its pull request steps, review rounds and the
boss's merges go through the Azure CLI; the boss merges only once the pull request's blocking
branch policies pass, and its build validations are its CI. See
[Azure DevOps](azure-devops.md) for its account, the permissions it needs and the branch
policies Proofkin waits for, and [Azure Repos](azure-repos.md) for each call.

**Isolation guarantees**

- Each agent starts its **own** Copilot CLI process and its own Node bridge (which runs its
  own Claude and Codex processes), each pointed at the profile's private home.
- Copilot is started with the profile's token and `--no-auto-login`, so it can't fall back to
  the machine's signed-in Copilot/`gh` user or to `GH_TOKEN`/`GITHUB_TOKEN`.
- Inherited `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `CODEX_API_KEY`, `GH_TOKEN`,
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME` and similar variables are removed from
  every provider process.
- An agent whose profile isn't signed in to an enabled provider **refuses to start** and
  prints the `auth login` command to run.
- At startup each agent prints the account each provider uses, e.g.
  `copilot: alice@github.com [profile 'worker1']`.
- Peers that delegate tasks never see any credentials; the agent doing the work uses its own.

## Sign in

| Provider | Command | What it does |
| --- | --- | --- |
| `copilot` | `proofkin auth login copilot --profile P --gh-user <login> [--host <ghe-host>]` | Uses that GitHub CLI account's token (fetched from `gh` each time the agent uses it, [see below](#tokens-the-agent-reads-from-gh)) |
| `copilot` | `proofkin auth login copilot --profile P --token [--host <ghe-host>]` | Prompts for a GitHub token (fine-grained PAT with *Copilot Requests*, or a `gho_` OAuth token) and saves it in the profile's secret store |
| `claude` | `proofkin auth login claude --profile P` | Browser sign-in (`claude auth login`) into the profile's own Claude config dir |
| `claude` | `proofkin auth login claude --profile P --api-key` | Prompts for an Anthropic API key |
| `claude` | `proofkin auth login claude --profile P --token` | Prompts for a long-lived OAuth token from `claude setup-token` |
| `codex` | `proofkin auth login codex --profile P` | Browser sign-in (`codex login`) into the profile's own `CODEX_HOME` |
| `codex` | `proofkin auth login codex --profile P --api-key` | Prompts for an OpenAI API key (saved by `codex login --with-api-key`) |
| `workiq` | `proofkin auth login workiq --profile P --tenant <id-or-domain> --client-id <app-id>` | Microsoft 365 work context: signs in to Entra ID in your browser (authorization code with PKCE, redirected to a loopback port on localhost; the address is printed too) and keeps the refresh token in the profile's secret store |
| `workiq` | `proofkin auth login workiq --profile P --tenant <id-or-domain> --client-id <app-id> --device-code` | Same, for machines without a browser: prints a web address and a code to enter on another device |
| `workiq` | `proofkin auth login workiq --profile P --cli [--account <email>] [--cli-path <path>]` | Same Work IQ, through Microsoft's Work IQ CLI instead (install it with `npm install -g @microsoft/workiq`). The sign-in finds the CLI: `--cli-path`, else `workiq` on the PATH, else in npm's global folder (`npm prefix -g`; a Node version manager such as nvm keeps that folder off the PATH), and saves where it is, so agents start the same one; only when there is none does Proofkin use `npx -y @microsoft/workiq`. It runs `workiq mcp` (with `--account <email>` when you give one; else the CLI's default account) and talks to it over stdio. The CLI signs in by itself with its own app, which your tenant's admin must have approved, and picks the tenant from the account, so Proofkin keeps no token. `auth status` names the account: the one you gave, else the CLI's default account (`workiq config show`). The CLI doesn't get the agent's provider credentials (`GH_TOKEN`, `ANTHROPIC_API_KEY` and so on). If the CLI says its EULA isn't accepted, run `workiq accept-eula` yourself; Proofkin never accepts it for you. The web UI's **Work IQ** card signs in through the Work IQ CLI too, with the same account and CLI path (see [Web UI](web-ui.md)) |

Secrets are read from a hidden prompt, or from stdin when piped. Every login is verified
right away; if verification fails, that provider is signed out again.

Work IQ needs your tenant's admin to set it up first: the client app (a public client with
the delegated `WorkIQAgent.Ask` permission and admin consent, and public client flows on for
`--device-code`), billing and the Work IQ policy. Without that, sign-in fails and says what
to ask the admin for; see [docs/work-iq.md](work-iq.md). The Work IQ sign-in is
checked right away against Work IQ (`tools/list`) and signed out again if that fails.

```powershell
proofkin auth status                    # every profile: which account each provider uses
proofkin auth status --profile worker1
proofkin auth logout codex --profile worker1
proofkin auth logout workiq --profile me   # removes the Work IQ account and its token
```

`auth status` also shows each profile's Work IQ account: user, tenant and connection.

### Tokens the agent reads from gh

gh keeps its tokens; the agent saves none of them. It reads a token from gh when it uses it,
not once when it starts: the token Copilot runs with (a profile signed in with `--gh-user`),
the profile's GitHub account's token for its pushes, fetches and API calls, and the tokens of
the [repository accounts](repository-accounts.md) that use gh auth. A Copilot that has run past
its token's expiry, or that answers with an authorization error, is replaced by one started
from a token read again. Only when that one is refused too does the run fail with the sign-in
error ([Troubleshooting](troubleshooting.md#copilot-task-failed-authorization-error)).
`gh webhook forward`, which listens for [GitHub's events](github-events.md), also keeps the token
it was started with: it is started again within about 10 minutes once gh gives another.

This matters because gh 2.108 signs in with expiring credentials by default: `gh auth login`
stores an access token that lasts 8 hours, and gh renews it when something asks it for the
token (`gh auth token`, `gh auth status`). Earlier gh versions, and sign-ins made with
`gh auth login --no-expiring` or after `gh config set expiring_credentials disabled`, keep a
token that doesn't expire. The agent works with both. After signing in again with
`gh auth login`, the agent uses the new sign-in at once, with no restart.

Agents of different profiles on one machine can use the same gh account. They take turns
reading it, so gh renews the token once, not several times at the same moment.

`proofkin doctor --profile P` says that this agent reads the gh account's token fresh. gh doesn't
say whether a sign-in expires, so doctor gives an expiry only when GitHub's answer has one. Its
report of gh's `expiring_credentials` setting is about new sign-ins: it says nothing of the
current one.

## Models

Unless a task names a model, each provider runs on its own default (Copilot's is whatever
the CLI picks for the account). A profile's owner chooses, per provider, the **default
model**, **which models tasks may ask for** (one or more, or any the account offers), the
**reasoning effort** tasks work at and **which efforts they may ask for**, and the
**context window** tasks run on and **which windows they may run on**. Peers then pick
only from those. In the web UI, **Models…** on the This agent card does it: the models the
account offers, by vendor, with their cost multiplier and the reasoning levels each
supports, to tick (Claude and Codex don't list theirs: name them), and the levels to tick.
Drafting a plan has [its own default model and reasoning](plans.md#drafting-a-plan-with-a-model).
Each digital worker has its own **Models…** in the Digital workers list, except one that runs a
factory agent's release, which sets them. Or from the CLI
(context windows only from the CLI: **Models…** keeps them as they are):

```powershell
proofkin models list --profile worker1                     # Copilot lists the models the account may use, with their efforts and context windows
proofkin models allow copilot claude-sonnet-5.5,gpt-6-sol --profile worker1
proofkin models allow copilot --efforts low,medium,high --profile worker1   # only these reasoning levels
proofkin models allow copilot --contexts default --profile worker1   # only the provider's normal context window
proofkin models default copilot claude-sonnet-5.5 --profile worker1
proofkin models default copilot claude-opus-5.5 --effort max --profile worker1
proofkin models default copilot claude-opus-5.5 --context default --profile worker1   # the normal window unless a task asks for max
proofkin models effort copilot high --profile worker1      # minimal, low, medium, high, xhigh or max
proofkin models default copilot none --profile worker1     # back to the provider's own
proofkin models effort copilot none --profile worker1      # back to the model's own effort
proofkin models allow copilot any --efforts any --contexts any --profile worker1   # any model, level and window again
```

A default must be one of the allowed models, the default effort one of the allowed
efforts, and the default context window one of the allowed windows. With a list and no
default, tasks that name none run on the first model in the
list (a provider's own default may not be allowed) and at the least effort in the list. A
task asking for another model or effort is refused, naming the ones allowed, so a squad
step can go to another member (squad steps, and *Any peer* tasks, that name a model or an
effort go first to members that allow them); Copilot sessions are also limited to the list.

Peers learn the settings, and the models the agent's account offers that they may ask
for (with the reasoning levels each supports), from its hello, and again whenever they
change: the settings are kept in `profile.json`, and a running agent applies a change
(from the web UI or the CLI) within seconds and tells its connected peers. A
[digital worker](#digital-workers) runs on its owner's settings for each provider it sets
nothing for, as it runs on the owner's accounts, and follows them when they change.

**Reasoning effort** is how hard the model thinks: `minimal`, `low`, `medium`, `high`,
`xhigh` or `max`. Copilot gets it per session, as each model supports it (`models list`
shows which): a model that supports fewer levels takes the nearest it supports below the
one asked for, and one that supports none runs at its own. Claude takes `low` to `max`
(`minimal` is `low`); Codex takes them all.

**Context window** is how much a model holds at once: the task's prompt, what it read and
the conversation so far. A long task that outgrows it is compacted or cut. Windows vary by
model and by provider, so Proofkin never assumes their sizes or names: it learns them from
the provider when the task runs, for the model the task runs on (after a
[fallback](lifecycle.md#the-agent-factory) to another model, that one's). A task runs on `max`, the
largest window its model offers on its provider, unless it, its plan or its worker's
owner says otherwise; `default` is the provider's normal window. Larger windows can cost
more.

- **Copilot** lists each model's context tiers with their windows and prices, and
  `models list` shows them in tokens, e.g. `context: default 200,000 tokens, long_context
  1,000,000 tokens (max)` for a model that offers a larger window at a higher price. A task
  on `max` asks its session for the tier with the largest window, and on `default` for the
  normal one. A model with one window, or with tiers whose sizes the list doesn't give,
  gets no tier: the CLI runs it as it would without Proofkin.
- **Claude**: on `max`, the bridge asks the Claude Agent SDK which models it offers (once
  per bridge), and runs the task on a variant of its model with a larger window where the
  SDK lists one with its size (as Claude Code names them, e.g. `model[1m]`). Otherwise the
  model runs on its normal window. The window a run had is the one the SDK's result reports,
  and the result names the model without the variant's suffix, e.g.
  `claude-opus-5.5 (1M context)`.
- **Codex** runs each model on its own window: its SDK takes none, so `max` and `default`
  change nothing there.

A model its provider doesn't describe keeps its normal window, and so does a task that
names no model on a worker without a default model (no model to look up). The worker's
owner can refuse the larger windows, per provider:
`proofkin models allow <provider> --contexts default` allows only the normal one, and
`max` or `any` allows up to the largest again. A task asking for a window its worker
doesn't allow isn't refused: it runs on the largest one allowed, and its result says so,
e.g. `claude-opus-5.5 (200K context, max context not allowed here)`. Only a name that
isn't a window is refused. With `--context max` or `--context default`,
`proofkin models default <provider> <model>` sets the window tasks that ask for none run
on (`--context none`: the largest allowed).
Tests: `lib::models::copilot_context_windows_come_from_its_models_list_not_from_constants`,
`lib::models::models_list_shows_each_models_context_windows_per_provider`,
`lib::llm::copilot::copilot_sessions_ask_for_the_largest_context_tier_the_models_list_gives`,
`bridge::claude_and_codex_ask_for_a_larger_context_window_only_where_their_sdk_offers_one`,
`agents::tasks_run_on_the_largest_context_window_their_worker_allows_and_say_which`,
`deploy::a_task_that_falls_back_to_another_model_runs_on_the_context_window_resolved_for_it`,
`lib::plan::parsing::steps_and_plans_name_their_context_window_like_effort_apart_from_knowledge_topics`
and `bin::agent::ask_and_delegate_take_a_context_window_like_effort`.

A task picks its model and effort with `model=` and `effort=` in a plan step,
`/ask` and `/delegate --model <name> --effort <level>`, the **Model** and **Reasoning**
fields of the web UI's Run task form and plan builder, or the `model` and `effort`
arguments of the MCP and A2A `delegate`, and its context window with `context=max` or
`context=default` in a plan step and `/ask` and `/delegate --context max|default`. Each
plan step uses its own settings first, then the plan's `model:`, `effort:` and `context:`
for any it doesn't set. Without those, it uses
its named agent's model if set, then its peer's defaults. The web UI lists what the chosen
peer lets you pick: the models it allows, or all its account offers when it allows any (by
vendor, with their cost multiplier; a name typed by hand only for a peer that lists none,
such as Claude, Codex or an older version), and the levels it allows that the chosen model
supports, its defaults selected (the default level as the model takes it). **Reasoning**'s
first choice says where that default comes from (issue
[#2332](https://github.com/mcbelton/proofkin/issues/2332)): the peer's default, "high
(worker's default)" ("this agent's" on this agent), as its owner sets it in **Models…**; the
least level it allows when it sets only some, "low (the least level worker allows)"; "xhigh
(nearest to worker's default, max)" for a model that doesn't take that level; and "The
model's own default" when it sets neither. For *Any peer* or a squad it lists what their
peers allow together ("Each peer's default"). The result names the model that did
the work, its effort and the context window it ran on, as its provider says it, e.g.
`claude-opus-5.5 (max reasoning, 1M context)`, and so does the signed output's model line
(`` **Model** `claude-opus-5.5` (copilot), max reasoning, 1M context ``). The task's usage
records the window in tokens and Copilot's tier, so cost reports can tell runs on larger
windows apart (see [audit log](commands.md#audit-log); test
`lib::llm::a_tasks_usage_records_the_context_window_and_tier_it_ran_on`).

## Example: two workers on two accounts

```powershell
proofkin auth login copilot --profile worker1 --gh-user alice
proofkin auth login copilot --profile worker2 --gh-user alice-corp --host mycorp.ghe.com
proofkin auth login claude  --profile worker2 --api-key
# allowlist them to each other (see Internet P2P), then:
proofkin --name worker1 --providers copilot --serve
proofkin --name worker2 --providers copilot,claude --serve
```

Several agents can share one identity by passing the same `--profile`. Each still runs its
own provider processes.

Workers on one machine that use the same Proofkin home share slots for folder check
commands, even across profiles. The default count is a quarter of the logical processors
(rounded down, at least one: three on a 12-core machine). Set `PROOFKIN_CHECK_SLOTS` to the
same positive whole number in each worker's environment; `1` lets one check that needs a
slot run at a time.
The locks live in `check-slots/slot-N.lock` in the Proofkin home (`PROOFKIN_HOME` if set).
The oldest waiting check takes the next free slot. Read-only built-in checks, such as
`spec:trace`, don't take a slot. The built-in `deps` check runs Cargo like a folder check.

<a id="resource-floors"></a>**Resource floors.** A worker also looks at what its machine has left before it starts work.
A peer's task doesn't start while the machine's available memory is under the memory floor
(the larger of a tenth of its memory and 2 GiB), or free space is under the disk floor (the
larger of a tenth of the volume and 10 GiB) on the volume of the Proofkin home or of the
worker's worktrees. A check that needs a slot waits for the same floors, on the volume of
the Proofkin home and of the folder it runs in, and also while the processors were more
than 90% busy over the last minute. The task or check waits next in line and says why in
its live progress, for example **waiting for memory: 1.4 GiB available, the floor is 2
GiB**, **waiting for disk space: 8.2 GiB free, the floor is 10 GiB** or **waiting for the
processors: 95% busy over the last minute, the ceiling is 90%**. It starts as soon as that
clears; the worker reads its resources at most every 30 seconds. Waits that hold no slot,
such as a pull request step waiting for GitHub, a sign-off or a team, are never held back.
Set `PROOFKIN_RESOURCE_FLOORS=off` in a worker's environment to start work without looking.
The worker measures processor use and memory on Linux and Windows, and free disk space on
Linux, macOS and Windows; what it can't measure never holds work back.

<a id="machine-task-budget"></a>**A task budget for the machine.** Set `PROOFKIN_MACHINE_TASKS` to the same positive whole
number in the environment of each worker on a machine to cap the tasks they run at once,
all together, for example `3`. They share it through `check-slots/task-N.lock` in the
Proofkin home, as they share check slots. Without it, each worker runs as many tasks as its
own slots allow. A task past the budget waits next in line saying **waiting for a free slot
on this machine: 3 of 3 in use**, and starts when a task ends on any of the workers. A boss
counts the budget too, by the last report of any member on the machine, since one agent's
report can lag behind another's: it doesn't place a squad or `#any` step on any agent of a
machine with no free slot while a member on another machine can take it, and doesn't move
one there, nor a pull request step's round. Each worker enforces its own budget, so the boss
counts the least that any of a machine's agents reports, which one without a budget doesn't
erase, and its web UI gets which agents enforce one and which run without one (`budgets` in
each peer's `machine`). A queued step or round that no member with room can take waits where
it is for the first free slot, its card saying so ([squads and plans](plans.md#squads-and-plans)). An
agent in WSL counts with its Windows host's agents, against the budget they report, once they
confirm it runs on their machine ([WSL and its host](wsl-host.md)).

<a id="limits-per-agent"></a>**Limits per agent.** `proofkin agent limits --profile P` shows an agent's floors, processor
ceiling, task budget, task slots and queue; options set them in its profile:

```sh
proofkin agent limits --memory-floor 4GiB --disk-floor 20GiB --cpu-ceiling 85 --machine-tasks 3 --profile worker
proofkin agent limits --tasks 3 --queue 20 --profile worker   # 3 peer tasks at once, 20 may wait
proofkin agent limits --reset --profile worker   # back to the defaults
```

`--tasks N` is how many of its peers' tasks the agent runs at once (default 2), and
`--queue N` how many may wait for a slot (default 10). A task past a full queue is refused
with the reason, for example **worker's queue is full: 10 of 10**. Sizes take `MiB`, `GiB`
and `TiB` (or `M`, `G`, `T`), and `MB`, `GB` and `TB` in powers of 1000. A ceiling outside 1
to 100%, a budget of 0 or 0 tasks at once is refused and changes nothing; options left out
keep their value. A running agent applies the change within a second, to its tasks and to
the checks it runs, and `--machine-tasks` takes the place of `PROOFKIN_MACHINE_TASKS` for
that agent. In the web UI, **This agent > Limits** in Settings sets the same limits and the
ranges below.

**How long it keeps what its tasks leave.** The same command sets how long the agent keeps the
model's session logs (`--keep-session-logs DAYS`, default 7) and the branches of ended tasks
whose work isn't needed (`--keep-task-branches DAYS`, default 14), how long an idle worktree
keeps its build caches (`--keep-idle-caches HOURS`, default 48), and how much a worktree's
build caches may take before its largest build tree is cleared (`--cache-cap SIZE`, default
40 GiB), for example
`proofkin agent limits --keep-session-logs 3 --cache-cap 60GiB --profile worker`. `--reset`
puts them back to their defaults with the rest. They are the owner's alone: no boss changes
them, and **This agent > Limits** doesn't show them. The agent's housekeeping applies them
from its next pass ([Housekeeping](housekeeping.md#the-four-limits)).

**Whose priority jumps its queue.** `--honor-priority own` (the default) lets only your own
bosses' plan priority above normal start their tasks ahead of other bosses' tasks waiting
for the agent's slots; another person's boss's tasks wait there as normal among the others'
([plan priority](plans.md#plan-priority)). `--honor-priority all` lets every boss's count. It is
yours alone too: no boss changes it, and `--reset` puts it back to `own`. A running agent
gives the tasks waiting their new turns within a second.

<a id="limit-ranges"></a>**What a controlling boss may change.** The machine's owner owns its capacity. From
another agent, `proofkin peers limits worker --disk-floor 20GiB --profile boss` asks a
connected peer that grants it control of its limits (`proofkin peers control boss on`, on
the peer) to change them, and with no options shows them. The boss may only go as far as
the peer's owner allows. For each limit the owner may set a range:

```sh
proofkin agent limits --tasks-max 4 --queue-max 30 --machine-tasks-max 6 --cpu-ceiling-max 95 \
  --memory-floor-min 2GiB --disk-floor-min 10GiB --profile worker
proofkin agent limits --reset-ranges --profile worker   # the boss may only lower the load
proofkin agent limits --reset-boss --profile worker     # undo the boss's changes
```

Without a range, a boss may only lower the load: fewer tasks, a shorter queue, higher
floors or a lower ceiling than the owner's own value, never past it. The peer checks every
request against its ranges, whatever the boss's dialog allowed, and refuses one past them
naming the range, for example **tasks: 6 is over this agent's maximum of 4**. The peer
keeps what it applied in its own profile, says so in its feed ("boss set this agent's
limits: tasks at once: 3 (within your range 1 to 4)") and its audit log records who changed
what, and answers with what it applied. A peer that doesn't grant control refuses, and an
older release doesn't answer.

The owner wins: any change the owner makes (`agent limits` or **This agent > Limits**)
replaces the boss's. While a boss's change is in effect, **This agent > Limits** says
**Set by boss: tasks at once: 3 (within your range 1 to 4)**, and **Reset to my values**
undoes it.

In the web UI, a peer that grants control of its limits has **Machine limits…** on its card
under **Connected peers**. The dialog shows the limits the peer reports, each with the
owner's value and how far this boss may set it ("1 to 4"), and **Save limits** asks the
peer to keep them as typed, each empty field back to the owner's value. A value outside
the range or otherwise wrong is named on its field before anything is sent, and the peer's
refusal shows in the dialog, keeping what was typed. Peers on older releases report
neither task slots, a queue nor ranges: their dialog shows only the other limits, as
before.

**Caps on what peers' tasks use of your accounts.** Besides the hourly limit
(`--tasks-per-hour`), you can cap what each peer's tasks use of your model accounts per day
and per month, in tasks, tokens and premium requests (`proofkin peers caps`, or **Usage
caps…** on the allowlist). Past a cap, the peer's new tasks are refused with the reason and
the feed tells you; `proofkin peers usage` shows what each peer used. See [What peers'
tasks use of your accounts](internet-p2p.md#peer-usage).

<a id="github-rate-limits"></a>**GitHub's rate limits.** The boss checks its plans' pull
requests (their checks, reviews and merges) with its owner's GitHub token, and so does a
worker the pull requests of the steps it runs, with its own. GitHub answers each call with
what is left of the token's rate limit, and the agent reads it from the answer's headers
(`gh api --include`). While less than a fifth of the token's GraphQL or REST limit is left,
it checks pull requests less often, so that what is left lasts until the limit resets; once
nothing is left, it waits for the reset (an hour at most). The feed says so, once until the
limit resets, for example **GitHub's rate limit for alice's token is low: 800 of 5,000 left
on its GraphQL API until it resets in 25 minutes; this agent checks pull requests less
often until then**, and again if it runs out.

<a id="disk-hygiene"></a>**Disk hygiene.** Each agent cleans up what its tasks leave by itself: a minute after it
starts, hourly and when one of its tasks ends, it removes the model's session logs, task
branches and worktrees' build caches past the limits above, keeping what its running and
resumable work uses ([Housekeeping](housekeeping.md) says what it removes, when, and what
it never removes). As a last resort, while free space on the volume of a worker's worktrees is
under its disk floor, the worker removes the build caches (`<folder>/<peer>/.cache/N`) of its
idle numbered worktrees, the least recently used first and never one a task works in, until it
has the floor plus 5 GiB free. It looks at most every 30 seconds and says what it removed in
its log and feed. `proofkin worktrees --profile P` lists the worktrees: whether a task works
in each, the space it and its build caches take, and when a task last used it. Beside them it
lists the task branches of the folders shared with worktrees and the model's session logs,
then the footprint they all make, the agent's last cleanup and how long it keeps each (see
`proofkin agent limits`). `proofkin worktrees --clean --profile P` runs the agent's
housekeeping now, keeping what the running agent's tasks use, and with `--dry-run` it lists
what it would remove, and why, and removes nothing
([more](housekeeping.md#proofkin-worktrees)).

**Updating Rust dependencies.** When a plan step adds or changes a crate in `Cargo.toml`,
put `deps` first in `verify=`, for example `verify=deps,fmt,clippy`. After the model edits
the manifest, the worker's runtime runs `cargo metadata --format-version 1` in the step's
worktree, without `--locked` and with the same network access as the folder's other
checks. Cargo updates `Cargo.lock` without building anything and keeps unrelated locked
versions. The runtime runs `deps` before any other check, even if it is listed later, and
commits the updated lockfile with the step's work. The model can build its change before
it finishes: in a step checked with `deps`, its `run_check` tool (**Checks while it works** in
[evidence-driven development](evidence-driven-development.md#evidence-driven-development-with-agents))
runs `deps` first when a `Cargo.toml` in the workspace changed since `deps`
last passed in the task (or since the task started), so checks that use `--locked` see the
updated lockfile. The tool's answer then starts with what changed, for example
`Cargo.lock: added copilot-sdk 2.0.7; removed github-copilot-sdk 1.0.35`. If `deps` fails,
say because a version doesn't exist, its failure is the answer and the asked check doesn't
run; the next call runs `deps` again. Either way the call counts as one run. A step without
`deps` gets no such update. Progress and signed evidence name the packages and versions
added, changed or removed since the task started, or since the runtime's `deps` passed in
an earlier attempt, including those the model's own checks locked first. Only after a
linked task is brought up to date with newer commits do they name just what the runtime's
`deps` changed. If a patch changes dependencies but doesn't update `Cargo.lock` and omits
`deps`, the result says `Cargo.lock wasn't updated:` and tells you to add `deps` to
`verify=`.

Workers and the model's `run_check` tool automatically keep the last five run times per
check name and command hash in `check-slots/durations.json`. A check skips the slot queue
only if all five runs finished in under 30 seconds. If a check that skipped the queue is
still running after 60 seconds, it is recorded as slow right away so its next run takes a
slot. Set `PROOFKIN_CHECK_SLOTS_QUICK_SECS` in each worker's environment to change the
30-second cutoff; `0` makes every check command take a slot. To read a peer's load and
its machine's, see [Slow work and overload](troubleshooting.md#slow-work-and-overload).

<a id="machine-telemetry"></a>**Machine telemetry.** While an agent that serves is
connected, it samples its machine every 15 seconds: processor use, memory available, free
space on its volumes (its Proofkin home's and its worktrees'), and the tasks and checks
running there. It sends the samples to its peers every 30 seconds, and at once when a
sample crosses one of its floors or its ceiling, either way. The boss keeps the last hour of
each machine in memory (none of it is saved). Each check run also records what its
processes cost, next to its time, in its evidence: their peak memory and processor time
(`"cost": {"peak_memory": …, "cpu_millis": …}`). On Windows a job object measures them; on
Linux the check's process group is read from `/proc` every half second. Where the platform
can't measure them (macOS), the cost is left out. The cost isn't signed, so older releases
still verify the evidence. From the saved runs the boss learns what each check typically
costs each member in each folder: the median time, peak memory and processor time of its
last 5 passing runs. In the web UI, each machine under **Connected peers** shows the last
hour's CPU, memory in use and fullest disk as small charts (a bar for each two minutes, a
gap where no sample came, and the range in words on its own line under the bars, so it
reads whole in the sidebar), its work, what each check typically
costs there (*w1 in app: claims 14 min, 12 GiB peak memory, 40 min of processor time*),
and each peer on an older release, with the release to upgrade to (*w2 (v0.53.0): history
and check costs not reported: v0.54.0; upgrade to report them*; before v0.52.0,
*resources not reported: v0.52.0*). `proofkin machines --profile P` prints the same from
the running agent:

```text
Machine 01234567: w1, w2
  Now: 8 processors, 35% busy over the last minute; memory: 20 GiB of 32 GiB available; …
  Work: 2 of 4 tasks, 1 of 2 checks
  Last hour (120 samples, oldest first, 2 min a column):
    CPU    |▁▁▂▃▅▅▇█▆▃▂▁▁▁▁▂▂▃▃▃▄▄▅▄▃▂▂▂▃▃| 5%–100%, now 35%
    Memory |▃▃▃▃▄▄▅▆▆▅▄▃▃▃▃▃▃▃▄▄▄▄▄▄▄▃▃▃▃▃| 8 GiB–24 GiB, now 20 GiB available
    Disk   |▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃| 400 GiB free
  Typical check costs (median of the last 5 passing runs):
    w1 in app: claims 14 min, 12 GiB peak memory, 40 min of processor time
```

Like the machine report, telemetry carries numbers only: never paths, process names or
host names. Only your own peers get these readings. Processor use over an hour can show when
someone is at the machine, so a peer that is [another person's](internet-p2p.md#another-persons-peers) gets
only what scheduling needs: its free task slots and whether there's room for a task now. It
gets the readings once you opt it in.

<a id="capacity"></a>**Capacity for the boss's AI, and limit proposals.** The boss's AI
sees each peer's capacity. Its MCP `list_peers` tool (and the leads' `list_peers`)
gives each peer a `capacity` with these fields:
- `load`: running, queued and slots.
- `machine`: the agents sharing it, the tasks and checks running, processors, memory and
  disk.
- `last_hour`: from the telemetry above. Its samples, the lowest memory available, the
  highest processor use, and how many times work waited for memory, disk or the processors.
- `checks`: each check's typical time, peak memory and processor time, by folder.
- `room`: whether it has a free slot, and when it is expected to have one.

The `capacity` tool returns the same for one `peer`, or for a `squad` (for example `#any`)
with each member's. Capacity is numbers only, plus peer, squad, folder and check names:
never paths or host names. Drafting a plan ([Drafting a plan with a
model](plans.md#drafting-a-plan-with-a-model)) is told each connected peer's capacity. Drafting and
the leads are told to:
- prefer a squad to a pinned `@peer` unless the plan needs one machine;
- stagger heavy steps (long or memory-hungry checks) rather than start them together on one
  machine;
- say in the plan's `about:` why work goes where it does.

The boss reviews its peers' machines every minute. It proposes a change at most once an
hour per peer, in three cases:
- **Pressure.** Work on a machine waited for memory or disk 3 times in the last hour, or 2 of
  its checks are running past twice their usual time. Processor use over the ceiling 3 times
  counts only with harm besides in the same hour: memory or disk ran short, a check runs past
  twice its usual time, or a task or check waited for the processor ceiling. A build machine
  keeps its processors busy, so processor use alone proposes nothing. The boss proposes
  a machine task budget one less than the most tasks that ran at once under that pressure
  (while the machine was past a floor or its ceiling, or, when only checks running long put
  it under pressure, now), so that it would have run fewer. It proposes none when at most 1
  task ran at once (a single task's pressure is the task's, not the budget's), or when the
  machine already works within that budget or a lower one: the least task budget its agents
  enforce, or without one its agents' slots, leaving out paused agents. Where its agents
  enforce a lower budget than that, the agents that don't get the least one enforced, never a
  higher one. Each agent enforces its own budget, so the proposal goes to each of the
  machine's agents that doesn't enforce it yet, and names them when others do: *… suggest a
  machine task budget of 1 for reader, which runs without one*. A machine under pressure gets
  no slot more.
- **The hourly review.** A peer's tasks waited for its slots in at least half of 10 or more
  looks while its machine stayed within its limits. The boss proposes one slot more.
- **After a move of work folders.** Once 3 checks ran where `proofkin setup work-drive` moved
  a profile's work folders, the boss looks once at what the move freed, while the machine
  stays within its limits. Where antivirus keeps enough fewer processors busy for each check
  that more tasks fit at the machine's task budget, it proposes a higher one, at most double,
  to each of its agents whose own budget is lower. It proposes none for a machine without a
  task budget, or when the move freed less than a task's processors ([after the
  move](work-drive.md#after-the-move)). An agent in WSL is reviewed with its Windows
  host's agents, as one machine ([WSL and its host](wsl-host.md)).

Each proposal comes with its evidence, for example *the machine of w1 and w2: memory went
under 2 GiB 4 times in the last hour while 3 tasks ran at once; suggest a machine task
budget of 2*. It goes to the boss's feed and to the machine's card under **Connected
peers**. The card shows what was proposed and to which agents (one proposal for each change,
whichever of the machine's agents it goes to), the evidence, the limits it changes, when, and
what became of it at each agent: *Applied within w1's owner's ranges*, *Sent to w1's owner to
apply on its own page: …* or *Not sent: …*. Under its numbers the boss's card says which of
the machine's agents enforce its task budget and which run without one: *office and office2
enforce its task budget of 1; reader runs without one and starts tasks regardless*, or,
when none does, *Without a task budget, its agents run up to 8 tasks*. A proposal leaves the
card once it no longer applies: its change is in effect at its agent; for a lower budget, the
machine stayed under its floors and ceiling for an hour since; or a day passed without the
boss proposing it again. The owner may apply it to the machine's agents with its **Apply…**
button, as below, or dismiss it with its **Dismiss** button (`POST
/api/capacity/proposals/{id}/dismiss`), which takes it off every card it is on and shows a
refusal under the button. The boss keeps the dismissal for a day, across restarts, and doesn't
propose that change for that machine again meanwhile, unless new evidence comes: memory or disk
ran short 3 times since, or a check went past twice its usual time since.

The owner may have the boss apply a machine's proposal to each of its agents in one request:
with **Apply…** on [the machine's card](web-ui.md), which lists each agent's limit now and after
and asks first, or with `POST /api/capacity/proposals/{id}/apply`. The boss asks each agent as
it does for a change of one peer's machine limits: with the same permission checks, within the
ranges its owner set, and with an entry in that agent's audit log. Its other limits stay. With
the body `{"agents": ["office"]}` it asks only the agents named, as **Apply…** does with those
its dialog listed; without a body, it asks them all. The answer's `targets` has each agent's
`status`:

| Status | What it means |
| --- | --- |
| `ready` | Apply asks this agent. In an answer: it wasn't among the `agents` named, or its connection closed before the request was sent, so it wasn't asked. |
| `applied` | It took the limits. |
| `in_effect` | It had them already, or a budget past them, so it wasn't asked. |
| `offline` | It isn't connected, so it wasn't asked. |
| `elsewhere` | It runs on another machine now, or hasn't said which yet, so it wasn't asked. |
| `not_allowed` | It doesn't let this boss change its limits, so it was sent nothing. |
| `refused` | It refused, for the reason in `why`. |
| `no_answer` | It was asked, but didn't say whether it took them, also when it disconnected since. |

An agent that isn't set doesn't stop the others. For one that doesn't let the boss, refused or
didn't answer, `command` is what sets the limits on its own machine, such as `proofkin agent
limits --machine-tasks 2 --profile <its profile>`. Each peer's `capacity_proposal` in
`/api/state` has the same `targets` before anything is applied, so the command is there from
the start, and `machine_id`, the machine it is for: an agent that moved to another since doesn't
bring it to that machine's card. Applying again asks only the agents that haven't taken the
limits.

The boss changes nothing when the proposal was dismissed or is gone (404), or is out of date
(409, with the reason): its change is in effect already, it no longer applies, or a newer
proposal for the machine replaced it, even one that left the card since. An applied proposal
stays on the card for a day, with `applied_at_ms` and how it ended at each agent, unless it is
dismissed, a newer one replaces it or the boss restarts. That doesn't make it last longer for
the agents left: once it no longer applies there, `out_of_date` says why, and applying it again
is refused (409).

Without the owner asking, the boss applies a proposal only when both of these hold:
- **Automatic limits** is on. It is off by default; find it in **Settings** under the
  agent's settings, next to the other plan settings.
- The peer grants the boss control of its limits, and the change is within the owner's
  [ranges](#limit-ranges).

Otherwise the boss sends the proposal to the peer. The peer's feed says so, and **This
agent > Limits** on the peer's own page lists it with its evidence. **Apply** makes it the
owner's own limits; **Dismiss** drops it. An agent on an older release ignores proposals.

`proofkin profile delete --profile P` removes a profile: its identity key, stored
credentials, allowlist and provider sign-ins (not while an agent runs with it; a profile
runs in one agent at a time).

`proofkin profile set name "Belton Albert" --profile P` sets your name, as people should read
it: the [stand-in](stand-in.md#stand-in)'s replies, its default label, its digest and Try it call you by
it. It isn't the profile's name, so it renames nothing. `proofkin profile set name ""` clears
it: then they use the display name of your Work IQ account, or else the profile's name. The
web UI sets it in **Settings › This agent › Your name**.

`proofkin profile set work-dir D:\proofkin --profile P` puts the profile's worktrees and clones
in a [work folder](work-folder.md), on a Dev Drive say, with no junction:
`<folder>/worktrees/<profile>` and `<folder>/repos/<profile>`. It moves them there, and their
shared folders and linked repositories follow; not while the profile's agent or one of its
tasks runs. `PROOFKIN_WORK_DIR` sets the work folder of the profiles that set none; the
profile's own setting wins. `work-dir ""` goes back to the variable, else the default.

`proofkin setup work-drive --profile P` puts the profile's work folders where its builds run
fast, as `proofkin doctor --profile P` checks them ([what doctor
says](doctor-work-folders.md)): on Windows it makes a Dev Drive and moves the worktrees,
clones and toolchain caches onto it; in WSL it moves the worktrees and clones off `/mnt/`; on
macOS it keeps Spotlight and Time Machine out of them; on Linux it changes nothing. It shows
each step and asks first (`--dry-run` shows them and changes nothing), and not while the
profile's agent runs. On Windows, Windows asks for elevation once, for the Dev Drive and the
scheduled task that mounts it when Windows starts and when someone signs in. It copies gently
(one thread at low priority, pausing while the processors are 80% busy), compares each copy and
removes the originals last, and never changes antivirus exclusions ([work
drive](work-drive.md)).

Your name is also your display name wherever people read who did something (#1890):
- **Pull requests**: one a worker opens for your plan's step names your agent by the name
  the worker's allowlist has for it, with your name beside it only as code: *Opened by
  Proofkin for **boss** (`Belton Albert`)*. As code, the name your agent sends mentions no
  one and links nothing, and the allowlist name still says who asked. The boss's merge
  comment says *merged this pull request for Belton Albert*.
- **The web UI**: its header shows it, with the profile's name in its tooltip, and your
  lines in the feed say *Belton Albert (you)*.
- **Your peers**: your agent tells them, and their web UIs show it as your agent's owner
  (*owned by Belton Albert*) and with its lines in their feed. A change in the web UI reaches
  connected peers at once; one made with `profile set name` while the agent runs reaches them
  when it starts again. Peers on an older release ignore it.

The profile's name stays the identity: `--profile`, audit records, allowlists and plan text
keep it. Without your name set, the profile's name shows in all of these, as before (the
display name of your Work IQ account is only for the stand-in).

## Digital workers

A **digital worker** is an autonomous agent with no identity of its own: it works on the
accounts of the person (profile) who created it, its **owner**.

```powershell
proofkin worker create tester --owner alice --role "test engineer for the parser" `
    --providers copilot --folder app --start-with-owner   # alice's agent runs it
proofkin --name tester --providers copilot --serve     # or run it yourself, on alice's Copilot sign-in
proofkin worker list --owner alice
proofkin worker remove tester                           # delete it
```

In alice's [web UI](web-ui.md), **Digital workers** does the same: **New worker** names it,
says what it's for, picks what it runs on alice's sign-ins (and signs alice in to Copilot
with a GitHub CLI account if she isn't yet) and the folders of hers it works in. Each
worker shows whether it is online, starting, going offline, offline, or stopped on its
own (with the end of its log, and when it starts again). Its **Availability** menu offers
**Online**, **Paused**, **Offline when idle** and **Offline now…**, each saying what it
does. **Offline when idle** lets accepted work finish before stopping the process;
**Offline now…** stops it immediately. **Online** starts it again (at once, for one
waiting to start again) or resumes it if paused. A digital worker always grants its
owner control. One explicitly taken offline stays stopped even if it is set to **Starts
with this agent**, or was waiting to start again; choose **Online** to start it again.

Under what it runs and where it works, a worker's row says what else it has: Work IQ, its MCP
servers and the folders they are set for, the skills it follows (one you deleted or made
private since is marked *(deleted or private)*), its memory's topics (*+lessons* when it keeps
lessons), models of its own, and its squads, for example "Work IQ · MCP: workiq (desk) · skills: code-review · memory:
glossary (+lessons) · models: its own · squads: #a, #b". What it doesn't have is left
out. Point at a part to read more. Its **More…** menu has:

- **Chat with it**: a new conversation in Chat that it answers;
- **Give it a task**: **Run task**, set to run on it;
- **Open its log** and **Open its audit log**: they show in the page, the latest entries of
  the audit log first, with **Load older**;
- **Show its data folder's path**: where the folder is, with **Copy path**. The page can't
  open a folder on the agent's computer;
- **Delete…**: removes the worker and its identity, once you type its name.

**Chat with it** and **Give it a task** need the worker online; otherwise the menu says why.

**New worker** and **Edit…** also set what the worker can use. A new worker has none of it
until you tick it:

- **Uses your Work IQ sign-in** lets it read Microsoft 365. Signed out of Work IQ, the dialog
  says how to sign in instead.
- **MCP servers**: under each folder you tick, the servers that folder offers, each with its
  tools. Ticking a server ticks its tools; untick those it shouldn't have. A server whose
  tools only it knows gives them all. Unticking the folder drops its servers.
- A folder's **Work IQ server** is for reading, and ticking it also ticks **Uses your Work IQ
  sign-in**. Where the folder offers changes, **It may also make changes in Microsoft 365** is
  a separate choice, and each change still needs your sign-off.
- **Skills it follows**: your skills, whose instructions go with each of its tasks that a peer
  they are shared with asked for. Each shows its name and what it does, those the worker has
  first. **Filter skills** narrows the list to those with your words in either, and the line
  beside it says how many are ticked ("2 of 38 ticked"). A ticked skill the filter hides stays
  ticked and is saved.
- **Run a factory agent**, only in **New worker**: each agent with an active release has
  **Deploy…**, which opens that agent's Deploy. It makes a new worker named after the agent. An
  agent with no active release says why.

The dialog's title stays at the top, and its error, **Cancel** and **Save** (**Create worker**
for a new one) at the bottom, while the form between them scrolls.

Saving a change to a worker's MCP servers takes off any set for its data folder, which the
dialog can't set; it says so when the worker has one.

**Edit…** opens the New digital worker dialog, titled "Edit NAME", filled in with what the
worker has now. **Save** changes any of:

- its **Role** (what it's for, which the Agent factory calls its role too), at most 200
  characters, with a count. It is kept as one line of text: a line break becomes a space;
- the **providers** it runs on (only your signed-in ones, as when you make a worker);
- the **folders** it works in, each shared as you share it. Taking a folder off stops the
  worker sharing it;
- **Work IQ** on your sign-in, its folders' **MCP servers** and its **skills**, as above;
- its **memory**: the knowledge topics put in every task, the lessons topic and the days
  lessons are kept (as `proofkin worker memory` sets them, below). A worker without any shows
  "Memory: none"; **Set up memory** opens its fields;
- **Starts with this agent**.

The name can't change, because it is the worker's peer name. Editing doesn't make a new
worker: it keeps its key, so the peers that allowlisted it, its squads and the plans that
name it still reach it, and its audit log stays. A change is checked as creating one is: a
provider you aren't signed in to, a folder you don't share, a role over the length limit,
Work IQ without your Work IQ sign-in, or a knowledge topic you don't have is refused. The
dialog says why beside the field and keeps what you entered, and nothing is changed. When a
running worker reads a change only when it starts, its row says so and offers **Restart when
idle** and **Restart now…**, which take it offline and then online again; keep the page open
until it is back. The feed and the worker's audit log say what changed, and the audit log who
changed it.

A worker that runs a [factory agent](agent-factory.md)'s release keeps what its deployment
sets: its role, providers, models, folders, MCP servers, skills and memory. The dialog shows them
read-only, with "Set by release X of factory agent Y: change them there", and **Open agent** to go
to the agent. Its row has no **Models…**, and the web UI's API refuses to change any of them, so
the worker doesn't drift from the pinned, evaluated release. Its **Work IQ** and **Starts with
this agent** still change here, but Work IQ can't be turned off while the release gives the
worker a folder's Work IQ server.

What a digital worker is, and what it does:

- The worker is its own peer: its own key, allowlist, [shared folders](security-model.md#shared-folders),
  hourly limits and [audit log](commands.md#audit-log). Peers allowlist it like any agent, and alice
  decides who may delegate to it and which folders it shares.
- It has **no accounts**: Copilot, Claude and Codex run with the owner's sign-in, in the
  worker's own private provider homes. `auth login`/`logout` are refused for workers, and
  `auth status` shows whose accounts they use. A worker can't own another worker.
- With `worker create --workiq`, the worker can use the owner's
  [Work IQ](work-iq.md#microsoft-365-work-context-work-iq) sign-in. While it serves tasks, its owner can
  ask it questions in **Chat** without setting up a folder's MCP server. The worker can read
  Microsoft 365 for those questions, but can't make changes.
- **What a worker is given, on create and on edit.** In the web UI (**New worker**, and
  **Edit…** on its row) or through the API, a worker can be given:
  - **Work IQ:** "Uses your Work IQ sign-in (reads Microsoft 365)", as `--workiq` does. It
    needs your Work IQ sign-in.
  - **MCP servers, per folder:** for each folder the worker works in, the MCP servers that
    folder offers, each with its tools; you tick the servers, and the tools, the worker gets.
    A worker gets none by default, and never more than the folder offers: the
    server must be offered, the tools must be ones it offers, and the access is the folder's
    or less, as for a [deployed agent](agent-factory.md#9-deployments-canary-and-rollback).
    Work IQ's server (`workiq`) is offered only for reading, and only with "Uses your Work IQ
    sign-in" ticked; ticking the server in a folder also ticks that sign-in, and asking for the
    server without `workiq` is refused naming both. It reads unless you choose **changes** for
    it (`--changes`, as in [Work IQ as a tool for tasks](security-model.md#work-iq-as-a-tool-for-tasks-mcpworkiq));
    each change still needs your sign-off, and a plan step's task never makes one.
  - **Skills it follows:** your skills, picked by name from the ones you have (the factory's
    Configure tab picks them the same way). The worker gets each with every task you give it,
    as it gets its role. It follows *your* skill by name, so it gets your changes to the skill
    and loses it when you delete it or make it private: the worker then runs without it, and
    its row marks it *(deleted or private)*. A peer that may give the worker tasks could have it
    repeat its instructions, so a task follows only the skills whose
    [sharing](skills.md#who-your-skills-go-to) reaches the peer that asked for it: you and your
    own peers get each of them; another person's peer gets one shared with any peer, or one that
    names it or a squad it is in, by the names on *your* allowlist, not the worker's. The task
    runs without the others, and its activity names them. The same goes for the rounds of a pull
    request step and for a review the worker does for a peer.
  - **Through the API,** `POST /api/workers` and `PATCH /api/workers/{name}` take `workiq`
    (`true` or `false`), `mcp` (a list of `{"folder", "server", "tools", "changes"}`) and
    `skills` (a list of names). On edit, a field you leave out is kept, and an empty list
    clears it. A request is refused with words naming the field when a folder doesn't offer
    the server or a tool, when a folder's Work IQ server is asked for without `workiq` (the
    refusal names both), when `workiq` is asked for and Work IQ isn't signed in, or when you
    have no skill of that name; nothing is saved.
  - Without these, a worker has no MCP server, even in a folder that offers one. `proofkin
    mcp add FOLDER SERVER … --profile NAME` still gives one from a terminal
    ([security model](security-model.md#work-iq-as-a-tool-for-tasks-mcpworkiq)).
- **A factory agent runs as a new worker.** A worker made from scratch has no release
  pinned, and an existing worker can't take one ("'NAME' is a digital worker already, and
  runs no release of NAME"). To run an agent, choose **Run a factory agent** in **New
  worker**: it lists your agents with an active release and goes to that agent's
  [Deploy](agent-factory.md#9-deployments-canary-and-rollback) (folders, canary, start),
  which makes a new worker named after the agent. An agent with no release says why there.
- Peers see `[digital worker of alice: test engineer for the parser]` next to it, and the
  role is given to the model with every task the worker runs.
- `worker create` allowlists the owner on the worker (tasks in its data folder, and in the
  `--folder` ones, which the worker shares as the owner does: same path, most access and
  checks) and the worker on the owner (chat only). Widen either with `peers allow`. The owner's
  running agent lets the worker in within seconds, and the command says whether it does; if it
  doesn't confirm it, restart it.
- **Its folders follow yours** ([#4327](https://github.com/mcbelton/proofkin/issues/4327)). When
  you change a folder you share, with a command or in the web UI, each of your workers that
  shares it under the same name and at the same path changes too:
  - You stop sharing it: it goes from the worker. You move it: it moves on the worker.
  - You lower its most access: the worker gets the lower of its own and yours. Raising yours
    never raises a worker's.
  - Its checks, worktrees or task limit change: the worker's become the same. Worktrees off
    also turns off the worker's pull request steps there.
  - You remove an MCP server, or a tool of one: it goes from the worker's copy too. A server
    replaced by a different one under its name counts as removed. One you add isn't added to
    the worker.
  - You limit an MCP server more: the worker's copy takes the limit. That is so for the other
    people's peers that may use it as you, the least access it needs and the rules on its
    arguments. Loosening yours never loosens a worker's.
  - You pause an MCP server, or turn its plugin off: it is paused on the worker too, until you
    resume it or turn the plugin on again. One paused on the worker itself stays paused when
    you resume yours or turn the plugin on again, and your agent's feed says so.
  - An update of a plugin changes how its MCP server starts: the worker's copy starts the same
    way.
  - A worker that runs a factory agent's release gets only the checks its release asks for, and
    [its deployment](agent-factory.md#9-deployments-canary-and-rollback) records what changed.

  The copy's other settings stay, and so do the worker's data folder, a folder of the same
  name at another path and an MCP server of the worker's own under the name of one of yours. A
  folder that goes from the worker also goes from what its allowlist lets you give it tasks in.
  The command's output, the web UI's answer and your agent's feed say which workers changed.
  They also name a worker that couldn't be changed, and why: the others still are. That worker
  takes no task until it has followed. Fix what it says: the change is tried again about every
  30 seconds while your agent runs, and when the worker starts. Your own folders stay as they
  were, and you are told why, when Proofkin can't tell which workers have to follow a change, or
  can't keep what they have to follow.
- **At each start**, however it is started, a worker compares its folders with yours of the
  same name and path. One with more access than you allow there is lowered to yours before
  the worker takes a task, and your agent's feed says so. A worker that runs a factory agent's
  release also loses the MCP servers and tools your folder no longer offers, takes your
  tighter limits on the others, and pauses those you paused. A folder you don't share stays as
  it is. If the worker can't compare or lower them, it doesn't start, and says why.
- **Run by its owner:** a worker that starts with its owner (`--start-with-owner`, or
  started from the web UI) runs as a background agent of the owner's agent, with the
  providers it was created with, and dials it. Its output is in `agent.log` in its
  profile folder. The owner's web UI server answers the end of that log (at most 256 KiB, in
  whole lines) at `GET /api/workers/{name}/log`, and a page of the worker's audit log, with
  the search and paging of `GET /api/audit`, at `GET /api/workers/{name}/audit`, for its
  own workers only. The owner's agent keeps it supervised
  ([#855](https://github.com/mcbelton/proofkin/issues/855)):
  - **It stops with its owner.** It reads its input, which the owner's agent holds, from
    the moment it starts, and stops cleanly when that input closes: when the owner's
    agent stops, or ends any other way, even killed. One still running 30 s after its
    input closed (stuck while it stops) ends itself, writing `the owner's agent closed
    this digital worker's input 30 s ago, and it hasn't stopped since: ending it` to its
    `agent.log`. A worker started independently without a terminal keeps running if its
    standard input closes.
  - **Stopping it has limits** ([#4663](https://github.com/mcbelton/proofkin/issues/4663)).
    It gets 10 s to quit, then its process (after an upgrade, the one that replaced it) is
    ended, which gets 5 s, and its profile's lock another 5 s to be free. What a stop gave up
    on is in the feed or in its error, and a command says it on standard error. If the
    process or the lock outlasts its limit, the worker can't start again until they are gone,
    so two copies never run on one profile, and the error says why. A process of the worker
    that was still starting, or waiting to take over after an upgrade, doesn't run it once it
    is stopped: the owner's agent names each run it starts in `agent.run`, in the worker's
    profile folder, and a stop deletes that file, for which it waits 5 s at most. A start that
    takes longer than 30 s, as when the disk hangs, says so; it goes on unless you stop the
    worker. **Offline** still waits
    for the worker's running steps, however long they take. After them it has 60 s to stop,
    then ends itself and says in its `agent.log` what its stop gave up on. A plan step that
    takes it back online waits 15 s for that stop, then fails and says so.
  - **It starts again when it stops on its own** (it crashed, or was ended in Task
    Manager): 5 s after its first stop, then twice as long after each stop that follows,
    up to 5 minutes, so one that keeps failing doesn't restart in a tight loop; after a
    run of 10 minutes, the wait is 5 s again. The feed says `Digital worker tester stopped
    on its own (exit code 1); it starts again in 5 s`, and **Digital workers** shows when.
    To keep it stopped, take it **Offline** (its **Availability** menu, or
    `proofkin peers offline tester`). If it can't start, the feed says why and when it
    tries again.
  - **It doesn't run on out of reach.** When the owner's agent starts and finds a worker
    that starts with it already running in a process it didn't start (run by hand, or
    left from an earlier run), it gives it 60 s to connect: one that connects is left
    where it runs, and one that stops meanwhile is started by the owner's agent.
    Otherwise the owner's agent ends that process (and those it started), and starts the
    worker itself. The feed says which. It ends only the process that recorded itself in
    the worker's profile folder when it started (`agent.pid`); one started by an older
    Proofkin didn't, so the feed asks you to stop it yourself (`/quit` or Ctrl+C) and
    start it from **Digital workers**.
- **Changing** a worker ([#4325](https://github.com/mcbelton/proofkin/issues/4325)):
  `PATCH /api/workers/{name}` on the owner's web UI server takes any of `role`, `providers`,
  `folders` (all it works in, besides its data folder), `workiq`, `mcp` (all the MCP servers
  it has in them, as described next), `skills` (all it follows of your skills, described below
  too), `memory` (`context`, `lessons`,
  `retention_days`) and `start_with_owner`. A setting left out stays as it is. `null` clears
  the role or the lessons topic, and puts the retention back to 90 days; an empty list clears
  the others.
  - What creating a worker or `proofkin worker memory` refuses is refused here too. The error
    starts with the setting's name, and nothing in the request is changed. When part of a
    change can't be saved, what was saved of it is put back.
  - Changes to one worker take turns: of two `folders` lists sent at once, the worker ends up
    with one or the other, not both.
  - A folder added is shared as the owner shares it, and one taken off is no longer shared.
    One that stays keeps its settings on the worker, and its MCP servers unless `mcp` is sent;
    one taken off takes its MCP servers with it. The worker's allowlist lets its owner give it
    tasks in the folders it has now.
  - The role, providers, folders, MCP servers, skills and memory of a worker that runs a factory
    agent's release come from that release: change them there. So do its models, which
    `PUT /api/workers/{name}/models` refuses to change. Its Work IQ use and its start with its
    owner can change here, but `workiq` can't be turned off while the release gives the worker a
    folder's Work IQ server.
  - The answer is the worker as `GET /api/workers` shows it. It has `applies_on_start: true`
    when the worker is running and reads some of the change only when it next starts: its
    role, providers, memory or a folder added.
  - The feed, and the worker's audit log (kind `worker_edit`), say what changed. The audit
    log also says who changed it.
- **Folders only the worker shares** ([#4327](https://github.com/mcbelton/proofkin/issues/4327)):
  a worker can have a folder its owner doesn't share, such as one added on the worker's own
  profile or one its owner stopped sharing. In `GET /api/workers`, each worker's
  `folder_shares` gives the `name` and `path` of its folders, besides its data folder, and
  `shared_by_owner`: whether one of the owner's shared folders has the same name and path. It is
  true too for the folder a factory agent's evaluation has the worker work in, which goes when
  the evaluation ends.
  - In the web UI, the worker's row and its **Edit…** say "Only tester shares desk", with its path
    and what that means ([#4549](https://github.com/mcbelton/proofkin/issues/4549)). **Take it
    off** takes effect at once, without **Save**. What else you changed in **Edit…** stays. If it
    can't be taken off, the reason shows beside the folder.
  - **Share it as yours…** opens the form that shares a folder, on **Get started**, with the
    folder's name and path filled in. Nothing is shared until you choose **Share folder**;
    **Cancel** goes back to the worker. If you share another folder by that name, the form warns
    that this one replaces it. From **Edit…** with unsaved changes, it asks before discarding them.
  - **Edit…** has no checkbox for such a folder. It lists the folder's MCP servers, saying which
    the worker's tasks go without because you don't share the folder, and **Save**
    keeps both. While the folder has servers of its own, changes to the worker's other MCP servers
    can't be saved: take the folder off first.
  - `DELETE /api/workers/{name}/folders/{folder}` takes such a folder off that worker only. Its
    files stay where they are, and the worker's allowlist no longer lets its owner give it tasks
    there. A running worker applies it within seconds. The answer, the feed and the audit log
    are as for a change.
  - It refuses a worker that isn't yours, a folder the worker doesn't have, its data folder,
    the folder its evaluation runs in, and a folder you share: for that one, change the
    worker's `folders`.
  - It also works on a worker that runs a factory agent's release. The folder goes from its
    [deployment](agent-factory.md#9-deployments-canary-and-rollback) too, whose record says so,
    and a later upgrade or rollback doesn't bring it back.
- **MCP servers** ([#4326](https://github.com/mcbelton/proofkin/issues/4326)): a worker has
  none of its folders'
  [MCP servers](security-model.md#mcp-servers-owner-controlled-tools-for-peers-tasks) until its
  owner gives it some.
  `POST /api/workers` and `PATCH /api/workers/{name}` take them in `mcp`, and
  `GET /api/workers` shows them in the same form:
  `[{"folder": "desk", "server": "tickets", "tools": ["read"], "changes": false}]`.
  - `folder` is one of the worker's folders, and `server` one that the owner's folder of that
    name offers now (not paused). `tools` are those the worker may call; left out, all that the
    folder offers of the server. The rest of the server's settings are the owner's.
  - Work IQ's server is given for reading. With `"changes": true` it has its change tools too,
    where the folder offers them; the owner still
    [signs off each change](work-iq.md#7-changes-in-microsoft-365).
  - A folder's Work IQ server needs **Uses your Work IQ sign-in** (`workiq`): a worker that
    would have the server without it is refused, also when only `workiq` is turned off.
  - Also refused: a folder that isn't the worker's, a server, tool or changes its owner's folder
    doesn't offer, an empty `tools` list, and Work IQ's server while the owner isn't signed in.
  - `mcp` replaces all the servers the worker has. Leaving `mcp` out of an edit keeps the
    servers it still has. If your folder doesn't offer one of them now, the dialog shows it
    as *not offered now* and you must leave it out of the list once you send it.
  - A server given from your folder stays held to what that folder offers. Each task gets only
    the tools, and Work IQ's changes, that the folder offers when the task starts (after any
    wait for a slot), at the stricter access and with the argument rules of both. A task that
    asks for a server you have paused or removed since, whose plugin you turned off or whose
    folder you no longer share is refused. Resuming a paused server lets the worker use it
    again, but once a removal reaches the worker's copy, offering it again doesn't give it
    back. A task is also refused if it comes from
    [another person's peer](security-model.md#other-peoples-peers-use-a-server-as-you) that your
    folder's offer no longer names, by your allowlist and squads, even if the worker's copy of
    the offer still does. How the server is started or reached (its
    command, address and secrets) stays as it was given until you send `mcp` again. A server you
    added to the worker from a terminal isn't held to your folder.
  - `GET /api/workers` lists what a worker's tasks go without in `mcp_gone`:
    `[{"folder": "desk", "server": "tickets", "all": false, "tools": ["close"], "changes": false}]`,
    where `all` means nothing of the server is offered now. The worker's row and **Edit…** mark
    it *not offered now*.
  - For the choices, `GET /api/workers` lists the servers each of the owner's folders offers
    (`folders[].mcp`: `server`, its `tools`, where none means every tool it has, `workiq` and
    `changes`), and whether Work IQ is signed in (`workiq`).
- **Skills** ([#4326](https://github.com/mcbelton/proofkin/issues/4326)): a worker follows none
  of its owner's [skills](skills.md) in its tasks until its owner gives it some.
  `POST /api/workers` and `PATCH /api/workers/{name}` take their names in `skills`, such as
  `["house-style", "code-review"]`: any that `GET /api/skills` lists, of your own, built in or a
  plugin's. `GET /api/workers` shows them in the same form.
  - Their text goes into the prompt of each task the worker runs, as its role does, with any
    skills the task brings: only those shared with the peer that asked for the task, as
    described under **Skills it follows** above. Chat questions get neither.
  - The worker keeps the names, not the text. Its next task follows what you changed in a skill,
    or in the list, with no restart.
  - A name you have no skill for is refused, and so is a
    [private skill](skills.md#who-your-skills-go-to), which goes into no prompt.
  - When you delete one of its skills, or make it private, its tasks run without it. The worker
    then has it in `skills_gone` instead of `skills`, until an edit sends `skills`. If you add a
    skill by that name again before that, or share it again, the worker follows it again.
  - A worker that runs a factory agent's release has that release's skills in `skills`, as they
    were when it was built. What you change, delete or make private since doesn't change them.
- **Deleting** a worker (`worker remove`, `profile delete`, or **Delete** in the web UI,
  which stops it first) deletes its key, allowlist, folder settings and audit log, and
  takes it off its owner's allowlist and out of its squads (a squad left empty goes), also
  those the owner's running agent uses. The commands say whether that agent does; if it doesn't
  confirm it, restart it. The worker's data folder stays. Stopping a worker waits (up to
  5 seconds) until its process has let
  go of its profile, so the web UI deletes a running worker in one go; one whose process
  didn't end, or whose profile is still in use, isn't deleted, and the web UI says so. A worker running outside its owner's
  agent isn't deleted until it stops. A factory agent's deployment on it ends (the agent
  and its releases stay; see [Agent factory](agent-factory.md)).
- Work stays private unless shared: a peer reaches only the folders the worker or owner
  explicitly shares with that peer.
- **Its machine.** A worker tells its bosses what it set of its machine itself, else what its
  owner set (`proofkin agent device`, `proofkin agent devbox`), else what its agent finds out.
  Work repositories and Microsoft 365 content go to it only while that machine is
  [company-managed](internet-p2p.md#company-managed-machines-and-work-repositories).
- **Memory:** `proofkin worker memory tester --context glossary,architecture --lessons
  tester-lessons` copies those topics of alice's knowledge base (`proofkin kb`, with their
  Microsoft 365 marks) to the worker and puts them in front of every task it serves (at
  most 24,000 characters, as external content). When the topics are larger, the worker
  puts in the sections most related to the task and says which it left out. A topic made
  from Microsoft 365 content goes only into the tasks of requesters who may have its
  labels (alice, known by her key, or a peer whose grant names them). The task's signed
  result records the knowledge by hash, and its evidence the labels, so the requester's
  plan marks what it does with the result: a later step to a peer without the grant is
  refused and `save=` marks the topic.
  A task whose checks passed adds a lesson to the `--lessons` topic, once, marked with the
  labels of what the task was given (what its plan says the task holds, and `unknown` if
  its model read Work IQ itself, so no peer gets it); lessons older than `--retention-days`
  (90) are removed. A plan step's lesson waits until the plan takes the step's
  [answer](plans.md#step-answers), in memory only: one that fails its step teaches nothing.
  A task from another person's agent that carried their topics or skills
  adds no lesson until the worker's owner lets its memory learn from it
  ([what a peer keeps](knowledge-sharing.md#6-on-the-peer-that-gets-it)). The topics you
  copy here aren't held to their [sharing scopes](knowledge-sharing.md), which govern
  what plan steps send, but [your decisions](owner-decisions.md) are refused while they
  are private, and as the `--lessons` topic. With no options it shows the memory; `--off`
  clears it. It takes effect when the worker next starts. The web UI's **Edit…** sets the
  same three things (the topics, the lessons topic and the days lessons are kept) and
  offers to restart the worker.

**Stand-in** (designed, not built yet): a personal AI assistant that answers for you in
Microsoft Teams while you're away, from knowledge topics you choose, always labeled as an AI
acting for you, or tells people their question is saved for you. When you're back, a digest
shows what it answered, how it did in each place, the questions no source covered, and what's
waiting. It runs on your own agent, with your own Microsoft
365 sign-in. See [docs/stand-in.md](stand-in.md), tracked in
[#824](https://github.com/mcbelton/proofkin/issues/824). A last model step writes each reply
the asker sees from the checked answer and the facts it may state only, in the tone you set
for a topic or a place (professional, friendly or brief, with a style note), structured and
posted as Teams HTML through an allowlist sanitizer; a reply check refuses any claim, link,
mention or subject beyond those facts, and the template reply goes instead. To a question that
mentions you, it can suggest or add a reaction (👀 👍 ✅ 🙏 🎉, never a negative one), as each
place says: see
[Replies written for the asker, and reactions](stand-in.md#replies-written-for-the-asker-and-reactions).
A place you list starts in Practice: the stand-in decides there as it would live but posts
nothing, and you grade each answer it would have given (Good, Small edits or Wrong), until
its score lets it go live; a topic change re-runs the place's graded questions and can send
it back to Practice. See
[Practicing in a place before going live](stand-in.md#practicing-in-a-place-before-going-live).

**Set up answering here**: after you **Add** a chat, team or channel in the dialog's Where it
listens tab, its row has **Set up answering here**, which guides you through what the tabs set,
in six steps, each saved as the tab that sets it would save it: **Subject** (a subject
suggested from the place's name and its recent questions, which you edit into the place's
brief, and the place's topic, picked or made before it has any sources), **Sources** (files, a
link, a Microsoft 365 search, or learning from the place), **Skills and read-only tools**
(suggested for the subject from your skills and your read-only MCP tools), **Rules** (the mode,
when it answers, what it does off the subject, who to contact and who knows the topic),
**Try it** (five questions suggested from the place's recent ones, judged in a batch), then
**Practice, then go live**. **Skip this step** leaves what a step sets as it is; **Cancel**
leaves the flow, and **Continue set-up** in the place's row reopens it where you left it.
Suggestions come only from the place you opened it from. Its Work IQ reads count on the
stand-in's own budget, keeping half of it each day for answering, and nothing read is kept.
See [Set up answering here](stand-in.md#set-up-answering-here).

A topic for a new subject is added in the Topics tab with no knowledge ticked and no sources:
its card says it only takes messages until it has knowledge or sources, and **Change** on it
adds files, links and Microsoft 365 searches under **Its sources**. When no knowledge base
topic fits, the knowledge field offers **Import from Microsoft 365…** with the topic's name
filled in. See
[A topic for a new subject](stand-in.md#the-topics-tab-a-topic-for-a-new-subject).

**Learn from this place** reads a group chat, meeting chat, team or channel you listed (the last
7, 30 or 90 days) and drafts an FAQ entry from each question there that you, or up to 20 people
you name, answered. It refuses, before reading anything, a place people outside your
organization can read, or whose sensitivity label the stand-in doesn't allow (a chat has no
label: allow `unlabeled` to learn from one). It spends the
stand-in's own Work IQ budget, keeping half of it each day for answering: it stops before it
would use that half, or when you press Stop. You approve
(into a topic, as that place's FAQ source), edit or reject each draft, which shows its
sensitivity label and a link to the message. Nothing is kept of the messages read or of a
rejected draft. Run it in the dialog's Where it listens tab, or with `proofkin standin learn`:
see [Learn from this place](stand-in.md#learn-from-this-place).

**Assigned issues and work items** (preview, [#2193](https://github.com/mcbelton/proofkin/issues/2193)):
a handler made from the Inbox's built-in **assigned-work** one takes the GitHub issues and Azure
Boards work items assigned to you in your connected repositories, proposes a plan for each that
runs only on the members you allow there, replies on the item once it starts, and follows it
until its pull request merges. See
[Assigned issues and work items](stand-in.md#assigned-issues-and-work-items).
