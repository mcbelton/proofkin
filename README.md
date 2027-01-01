# Proofkin

**Peer-to-peer agents that prove their work.** (Code name: *Murmuration*.)

**New here? [Use Proofkin on your repository in 10 minutes](docs/get-started.md).** It
takes you from installing to the first plan on your own repository: **Get started** in the
web UI, then **Connect a repository** for a GitHub or Azure DevOps repository (or
`proofkin start` and `proofkin repo connect` in a terminal).

**Trust, privacy and compliance:** [`docs/trust.md`](docs/trust.md) is the one page that says
what Proofkin does and links each rule to where it is explained.

Peer-to-peer agents in Rust that run and delegate LLM coding tasks **over the internet**.
Agents connect with [iroh](https://iroh.computer) (encrypted QUIC, NAT hole punching, relay
fallback), are addressed by public key instead of IP, only talk to peers on their
allowlist, discover each other by gossip, and advertise which LLM providers they serve.
Any agent can run a task locally or delegate it to a peer:

| Provider | SDK | How it is used |
| --- | --- | --- |
| `copilot` | [GitHub Copilot SDK for Rust](https://github.com/github/copilot-sdk/tree/main/rust) (`copilot-sdk` crate, official) | Native Rust, drives the Copilot CLI over JSON-RPC (protocol v4) |
| `claude` | [Claude Agent SDK](https://github.com/anthropics/claude-agent-sdk-typescript) (`@anthropic-ai/claude-agent-sdk`, official) | Via the Node bridge in [bridge/](bridge/) |
| `codex` | [OpenAI Codex SDK](https://github.com/openai/codex/tree/main/sdk/typescript) (`@openai/codex-sdk`, official) | Via the Node bridge in [bridge/](bridge/) |

Claude and Codex publish official SDKs only for TypeScript and Python, so they are reached
through a small Node process ([bridge/index.mjs](bridge/index.mjs)) instead of unofficial
Rust ports.

**Every agent has its own provider instances and accounts.** An agent runs under a
*profile* (default: its `--name`) with private Copilot, Claude and Codex homes and its own
credentials, so different agents can use different GitHub, Anthropic and OpenAI accounts.
An agent never uses the machine's global Copilot/Claude/Codex sign-in. See
[Accounts and profiles](docs/accounts-and-profiles.md) and [Internet P2P](docs/internet-p2p.md).

Everything else is on a page of [docs/](docs/), listed [below](#documentation).

## Install (no source code or Rust needed)

Prebuilt binaries for Windows (x64, ARM64), Linux (x64, ARM64) and macOS (Apple Silicon) come
with every [GitHub release](https://github.com/mcbelton/proofkin/releases). One executable,
`proofkin`, holds everything an agent needs at runtime except the provider CLIs.

```powershell
# Windows (PowerShell)
irm https://github.com/mcbelton/proofkin/releases/latest/download/install.ps1 | iex
```

```sh
# Linux / macOS
curl -fsSL https://github.com/mcbelton/proofkin/releases/latest/download/install.sh | sh
```

Open a new terminal afterwards. [docs/install.md](docs/install.md) has the provider CLIs,
a specific version, `proofkin --upgrade` and how a running agent restarts.

## Develop Proofkin itself

To use Proofkin on your own repository, follow
[Use Proofkin on your repository in 10 minutes](docs/get-started.md) instead. This part builds,
tests and demonstrates Proofkin from its source.

[docs/develop.md](docs/develop.md) has the rest: requirements, setup, the bridge, releasing,
verifying the setup and the tests.

### Quick start (Windows, after setup)

Get the source once, then run these from its folder in any PowerShell window. The script
reloads `PATH` itself, so it also works in terminals opened before Rust was installed:

```powershell
git clone https://github.com/mcbelton/proofkin   # once
cd proofkin
.\scripts\p2p.ps1 doctor      # checks every prerequisite, prints the fix for anything missing
.\scripts\p2p.ps1 test        # automated tests (no LLM sign-in needed)
.\scripts\p2p.ps1 demo        # worker + boss windows, allowlisted to each other, connected over the internet
.\scripts\p2p.ps1 live-test   # 4 agents over the internet, 2 accounts, allowlist + real Copilot delegation (needs Python)
.\scripts\p2p.ps1 evidence    # every claim in evidence/claims.json checked against its tests (add -Live for the internet test)
```

In the **boss** window wait for `+ worker`, then type `/peers` and
`/delegate copilot@worker:repo Summarize README.md in 3 bullets` (`repo` is this folder,
which the demo shares read-only with boss; see [Shared folders](docs/security-model.md#shared-folders)).
The answer is printed in the boss window, and the worker window shows the task starting and
finishing. Type `/quit` in each window to exit.

`demo` signs the `worker` profile in to Copilot with your first GitHub CLI account and
allowlists `worker` and `boss` to each other. To pick the account yourself:
`.\scripts\p2p.ps1 agent auth login copilot --profile worker --gh-user <login>`.
To run any Proofkin command through the script: `.\scripts\p2p.ps1 agent <args>`, e.g.
`.\scripts\p2p.ps1 agent auth status`.
If PowerShell refuses to run the script, use
`powershell -ExecutionPolicy Bypass -File .\scripts\p2p.ps1 doctor`.

## Requirements

The Rust toolchain (1.94 or newer), a linker, Node.js for the Claude and Codex bridge, and the
Copilot and GitHub CLIs. See [Requirements](docs/develop.md#requirements).

## Setup on Windows

Step by step: the Rust toolchain, Node.js, the Copilot CLI and GitHub CLI, then a new
terminal. See [Setup on Windows](docs/develop.md#setup-on-windows).

## Setup on Linux / macOS

The same setup from a shell. See [Setup on Linux / macOS](docs/develop.md#setup-on-linux--macos).

## Install the bridge (Claude and Codex SDKs)

The Node process that reaches the Claude and Codex SDKs: `npm install` in `bridge/`. See
[Install the bridge](docs/develop.md#install-the-bridge-claude-and-codex-sdks).

## Releasing

Proofkin releases itself with its own commands: release notes, then publishing. See
[Releasing](docs/develop.md#releasing).

## Accounts and profiles

Each agent runs under a profile with private Copilot, Claude and Codex homes and its own
credentials. See [Accounts and profiles](docs/accounts-and-profiles.md).

## Internet P2P

How agents find and trust each other over the internet: keys, NAT traversal, allowlists,
tickets and limits. See [Internet P2P](docs/internet-p2p.md).

## Verify the setup

Commands that show the toolchain is ready. See
[Verify the setup](docs/develop.md#verify-the-setup).

## Run

Run agents, plans and pull requests. Each page below covers one part:

- [Commands, the audit log, cancelling tasks, checks on demand and options](docs/commands.md)
- [Squads and plans, Microsoft 365 in a step, team steps, projects and schedules](docs/plans.md)
- [Pull request steps](docs/pull-request-steps.md)
- [Evidence-driven development with agents](docs/evidence-driven-development.md)
- [The lifecycle: from a fresh project to operations](docs/lifecycle.md)
- [Releases: the boss cuts, checks, publishes and deploys a release on its own](docs/releases.md)
- [From an idea](docs/from-an-idea.md)
- [Spec-driven development, Spec Kit and OpenSpec, design and reviews](docs/specs-and-design.md)

## Web UI

Drive an agent from a browser with `--ui`: chats, plans, tasks, settings and the Develop
screen. See [Web UI](docs/web-ui.md).

## Connect other agents (MCP and A2A)

Let your editor's agent or any A2A agent hand work to your peers. See
[Connect other agents](docs/connect-other-agents.md).

## Microsoft 365 work context (Work IQ)

**Microsoft 365 work context (preview).** With a [Work IQ](docs/work-iq.md) sign-in
(`proofkin auth login workiq`), a plan step can start from cited results from your mail,
meetings, files and Teams (`workiq=`). A step can also ask Microsoft 365 Copilot or one of
your organization's agents (`@workiq`), and `proofkin kb import workiq` keeps what it finds
as knowledge. Work data stays with you: a peer gets it only with your grant, within the
sensitivity labels you choose and on a [company-managed
machine](docs/internet-p2p.md#company-managed-machines-and-work-repositories), and every call is audited. See
[Microsoft 365 work context (Work IQ)](docs/work-iq.md#microsoft-365-work-context-work-iq) for setup, your
admin's steps and a first plan.

## Lead sessions

A conversation with a lead: a model that reads what you and your project are doing and does
the work you ask for, with your approval. See [Lead sessions](docs/lead-sessions.md).

## Stand-in

A personal assistant that answers for you in Microsoft Teams while you're away (design). See
[Stand-in](docs/stand-in.md#stand-in).

## Inbox

What people ask you for in Teams, mail, GitHub and Azure Boards, in one place, sorted by
triage. See [Inbox](docs/inbox.md#inbox).

## Security model

How Proofkin limits what agents, peers and the web UI can read, write and run. See
[Security model](docs/security-model.md), and [Trust, privacy and compliance](docs/trust.md) for
the short version.

## Test

How to run Proofkin's own tests and lints. See [Test](docs/develop.md#test).

## Evidence-driven development

How Proofkin itself is built: claims and the tests that prove them. See
[Evidence-driven development](docs/develop.md#evidence-driven-development). To run it on your
own projects with a team of agents, see
[Evidence-driven development with agents](docs/evidence-driven-development.md).

## Troubleshooting

**When something goes wrong.** [docs/troubleshooting.md](docs/troubleshooting.md) says
where to look when a plan step fails, stalls or is slow, what each progress and failure
message means, how to tell whether the boss resumed a run, why a worker can't build, what to
do when a worker runs short of disk space, how to review the commits the boss adds to a pull
request, and how to reach the web UI remotely. The built-in [`diagnose` skill](docs/lifecycle.md) gives a
model the same steps.

Two sections on speed:
[Faster builds on a Windows worker](docs/troubleshooting.md#faster-builds-on-a-windows-worker)
and [How long CI takes](docs/troubleshooting.md#how-long-ci-takes).

## Layout

Which source file does what. See [Layout](docs/layout.md).

## Documentation

Every page of [docs/](docs/):

- Start here: [Use Proofkin on your repository in 10 minutes](docs/get-started.md),
  [Install](docs/install.md), [Trust, privacy and compliance](docs/trust.md),
  [Troubleshooting](docs/troubleshooting.md)
- Develop and run: [Develop Proofkin](docs/develop.md), [Layout](docs/layout.md),
  [Accounts and profiles](docs/accounts-and-profiles.md), [Internet P2P](docs/internet-p2p.md),
  [Run: commands and options](docs/commands.md), [Settings](docs/settings.md),
  [Host Proofkin on a VPS](docs/vps.md), [An agent in WSL](docs/wsl-host.md),
  [Housekeeping](docs/housekeeping.md), [What `proofkin doctor` says about builds](docs/doctor-work-folders.md)
- Plans: [Plans](docs/plans.md), [Plan conventions](docs/plan-conventions.md),
  [Pull request steps](docs/pull-request-steps.md),
  [Evidence-driven development with agents](docs/evidence-driven-development.md),
  [The lifecycle](docs/lifecycle.md), [Releases](docs/releases.md),
  [From an idea](docs/from-an-idea.md),
  [Specs and design](docs/specs-and-design.md), [Skills](docs/skills.md),
  [Versions per project](docs/versions-per-project.md) (a design, not built yet),
  [Model picks for plan steps](docs/model-policy.md), [Your decisions](docs/owner-decisions.md)
- The plan view: [layout](docs/plan-layout.md), [summary strip](docs/plan-summary.md),
  [table](docs/plan-table.md), [Timeline](docs/plan-timeline.md), [data](docs/plan-view-data.md)
- Pull requests and CI: [Fix main first](docs/fix-main-first.md), [CI start](docs/ci-start.md),
  [Cancelled checks](docs/cancelled-checks.md), [Check time](docs/check-time.md),
  [Merge time](docs/merge-time.md), [Merge rules](docs/merge-rules.md),
  [CI-fix logs](docs/ci-fix-logs.md), [GitHub events](docs/github-events.md),
  [When the branch holder is away](docs/pull-request-branch-holder.md),
  [The run performance ledger](docs/run-ledger.md),
  [Searching runs and the audit log](docs/runs-and-audit-search.md)
- Repositories: [Connect a repository](docs/connect-repository.md),
  [Repository accounts](docs/repository-accounts.md), [Azure DevOps](docs/azure-devops.md),
  [Azure Repos](docs/azure-repos.md), [Board items](docs/board-items.md),
  [Work repositories](docs/work-repositories.md), [Work folder](docs/work-folder.md),
  [Work drive](docs/work-drive.md)
- Web UI: [Web UI](docs/web-ui.md), [UX design guidelines](docs/ux-guidelines.md),
  [Avatars](docs/avatars.md), [Finding in Tasks](docs/tasks-find.md),
  [Tasks by status](docs/tasks-groups.md),
  [Sorting and filtering Tasks](docs/tasks-section-filters.md),
  [Usual absences](docs/usual-absences.md)
- Chats, memory and knowledge: [Conversation memory](docs/conversation-memory.md),
  [A conversation's working memory](docs/chat-memory.md),
  [What a question carries](docs/chat-context.md), [The chats' search index](docs/chat-index.md),
  [Sharing your knowledge with peers](docs/knowledge-sharing.md)
- Other agents and work context: [Connect other agents](docs/connect-other-agents.md),
  [Work IQ](docs/work-iq.md), [Lead sessions](docs/lead-sessions.md),
  [Keeping lead sessions](docs/develop-sessions.md), [Stand-in](docs/stand-in.md),
  [Inbox](docs/inbox.md)
- Security: [Security model](docs/security-model.md)
- Agent factory: [Design](docs/agent-factory.md), [Brief](docs/agent-factory/brief.md),
  [Spec](docs/agent-factory/spec/SPEC.md),
  [Architecture](docs/agent-factory/design/architecture.md),
  [Data dictionary](docs/agent-factory/design/data-dictionary.md),
  [Data flows](docs/agent-factory/design/dataflow.md),
  [Operations](docs/agent-factory/design/operations.md),
  [Test plan](docs/agent-factory/design/test-plan.md),
  [Threat model](docs/agent-factory/design/threat-model.md),
  [Workflows](docs/agent-factory/design/workflows.md); decisions
  [ADR-0001](docs/agent-factory/design/adr/ADR-0001-local-first-factory.md),
  [ADR-0002](docs/agent-factory/design/adr/ADR-0002-declarative-blueprints.md),
  [ADR-0003](docs/agent-factory/design/adr/ADR-0003-real-path-evaluation.md),
  [ADR-0004](docs/agent-factory/design/adr/ADR-0004-signed-releases.md),
  [ADR-0005](docs/agent-factory/design/adr/ADR-0005-workers-as-deployments.md),
  [ADR-0006](docs/agent-factory/design/adr/ADR-0006-knowledge-memory.md),
  [ADR-0007](docs/agent-factory/design/adr/ADR-0007-peer-to-peer-catalog.md)

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. The vendored iroh copy in [vendor/iroh/](vendor/iroh/) keeps its own
license (MIT OR Apache-2.0).
