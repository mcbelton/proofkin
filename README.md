# Proofkin

**Peer-to-peer agents that prove their work.** (Code name: *Murmuration*.)

**New here? [Use Proofkin on your repository in 10 minutes](docs/get-started.md).** It
takes you from installing to the first plan on your own repository: **Get started** in the
web UI, then **Connect a repository** for a GitHub or Azure DevOps repository (or
`proofkin start` and `proofkin repo connect` in a terminal).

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
[Accounts and profiles](#accounts-and-profiles) and [Internet P2P](#internet-p2p).

**Microsoft 365 work context (preview).** With a [Work IQ](docs/work-iq.md) sign-in
(`proofkin auth login workiq`), a plan step can start from cited results from your mail,
meetings, files and Teams (`workiq=`). A step can also ask Microsoft 365 Copilot or one of
your organization's agents (`@workiq`), and `proofkin kb import workiq` keeps what it finds
as knowledge. Work data stays with you: a peer gets it only with your grant and within the
sensitivity labels you choose, and every call is audited. See
[Microsoft 365 work context (Work IQ)](#microsoft-365-work-context-work-iq) for setup, your
admin's steps and a first plan.

**When something goes wrong.** [docs/troubleshooting.md](docs/troubleshooting.md) says
where to look when a plan step fails, stalls or is slow, what each progress and failure
message means, how to tell whether the boss resumed a run, why a worker can't build, what to
do when a worker runs short of disk space, how to review the commits the boss adds to a pull
request, and how to reach the web UI remotely. The built-in [`diagnose` skill](#the-lifecycle-from-a-fresh-project-to-operations) gives a
model the same steps.

## Install (no source code or Rust needed)

Prebuilt binaries for Windows (x64, ARM64), Linux (x64, ARM64) and macOS (Apple Silicon) are published as
[GitHub releases](https://github.com/mcbelton/proofkin/releases). Everything an agent
needs at runtime is in the one `proofkin` executable, except the provider CLIs below.

**1. Install Proofkin**

```powershell
# Windows (PowerShell)
irm https://github.com/mcbelton/proofkin/releases/latest/download/install.ps1 | iex
```

```sh
# Linux / macOS
curl -fsSL https://github.com/mcbelton/proofkin/releases/latest/download/install.sh | sh
```

The installer puts `proofkin` in `%LOCALAPPDATA%\proofkin\bin` (Windows) or
`~/.local/bin`, and adds it to `PATH`; open a new terminal afterwards. You can also
download the archive for your platform from the
[releases page](https://github.com/mcbelton/proofkin/releases) and put `proofkin`
anywhere on `PATH`; a `-symbols.zip` beside a Windows archive holds only its
`proofkin.pdb`, for [stacks from a hung agent](#getting-a-stack-from-a-hung-agent). To
install a specific version on Windows, download `install.ps1` and run
`.\install.ps1 -Version v0.1.2` (Linux/macOS: `PROOFKIN_VERSION=v0.1.2 sh install.sh`).
To host a boss on a server under your own domain, use the container image instead:
[Host on a VPS](#host-on-a-vps-container-image).

Run `proofkin --upgrade` (or `proofkin --update`) to install the latest release.
`proofkin --upgrade 0.32.1` installs that version, even if it's older. The command
replaces the release binary in place after checking the download against `SHA256SUMS`
and its attestation of who built it (below).
If both the agent and its [sign-in service](#running-an-agent-unattended) are running,
the command asks the agent to restart through the service when idle; otherwise, a
running agent keeps the old version until you restart it. A boss restarts by itself this
way even with plans running, so you don't need to stop it. It waits only for the local work
a restart would lose: chat questions (also those to the digital workers it supervises),
plan drafts, Develop turns, checks and tasks, and the short sections of a web UI plan run
that save its record, post to GitHub or Azure Boards, merge or start a step. While the
restart waits, a new section waits up to 30 seconds before it starts, so sections that keep
starting can't hold the restart off; one that takes in a step's result or a sign-off that
came doesn't wait. A plan run that waits, for its steps on peers, CI, sign-offs or `wait:`,
doesn't hold up the restart: the run [goes on after it](#plan-resume), without posting a
comment, merging or starting a step a second time, or losing a step's result or a sign-off. A
sign-off you answer once the restart has begun is refused, as a notice to answer again
once the agent is back and asks again. A plan run that isn't kept for a restart, such as
a scheduled plan on an agent without its web UI, holds it up until the run ends. While the
restart waits, the agent takes no new chat questions (also to its digital workers), plan
drafts, Develop turns, tasks or checks: it answers at once that it is restarting in a
moment, to ask again once it's back. The web UI shows that answer as a notice where you
asked, not as a failure, and a banner under its top bar says what the restart waits for
until the agent is back. Nor does the agent propose next steps in Microsoft 365 for a chat
answer that comes meanwhile. **Settings › This agent**, `proofkin peers list` and `/peers` on
its terminal say so too, such as "Will restart to v0.57.0 when idle; waiting for 1 chat
question". A digital worker started by its owner's agent restarts with that agent. For
builds from source, update the way you built Proofkin. For private repositories, use the
installer instead.

To let an agent update itself, turn on **Install new releases when idle** beside
**Automatic peer upgrades** in the **Plans** card, or run
`proofkin plans install-releases on --profile boss` (`off` to stop). It is off by
default. A release build checks GitHub when the agent starts and every four hours
without holding up work. It announces a newer version in the feed, then waits until
it is idle to verify its platform download against `SHA256SUMS` and its attestation, try
the binary, and
restart with the same arguments or through its sign-in service. It never installs an
older version. Failed lookups, downloads and verification leave it running on the
current version and say why in the feed. A build from source cannot replace itself.
If the boss also has automatic peer upgrades on, after it restarts, its older peers
that allow it can follow it to the new release without checking GitHub themselves.

Release lookups use `GH_TOKEN`, then `GITHUB_TOKEN` if `GH_TOKEN` is unset or blank, then
no token. Without a token, GitHub allows 60 requests an hour per public IP address, and
every machine behind the same address (a cloud devbox's or an office's) shares them. When
that limit is used up, Proofkin asks the GitHub CLI for its sign-in: if `gh` is on `PATH`,
it runs `gh auth token --hostname github.com` without input for at most 10 seconds, and
looks the release up once more with that token. The result then says *GitHub's limit on
requests without a token from this network was used up, so this used the GitHub CLI's
sign-in*. The GitHub CLI is never asked when `GH_TOKEN` or `GITHUB_TOKEN` is set, or when
the lookup without a token works. Its token is handled like `GH_TOKEN`: it goes only with
the release lookup to GitHub's API, never with the downloads, and it is never printed,
logged or shown in an error.

If the lookup still fails, the binary is unchanged and the error says why, with the reset
time in local time when GitHub gives it:

- No GitHub CLI sign-in (no `gh`, not signed in, or it fails or takes too long): *GitHub's
  limit on requests without a token from this network is used up until HH:MM; sign in the
  GitHub CLI (gh auth login) or set GH_TOKEN to use your account's limit, or try again
  then; nothing was changed*.
- The GitHub CLI's limit is used up too: *GitHub's limit for the GitHub CLI's sign-in is
  used up until HH:MM; try again then; nothing was changed*.
- GitHub refuses the GitHub CLI's token: *GitHub refused the GitHub CLI's token (HTTP
  401): run gh auth login again, or set GH_TOKEN; nothing was changed*.
- With `GH_TOKEN` or `GITHUB_TOKEN` set, the error names the variable whose limit is used
  up or whose token GitHub refused.

This is the same for `--upgrade`, `--update`, an agent's idle installs and peer upgrades,
whichever provider the agents use (Copilot, Claude or Codex): upgrades only talk to
GitHub's releases, or to the mirror you name (below). An upgrading agent uses the token in
its own environment, or the GitHub CLI on its own `PATH`, signed in as the user it runs as;
set either up before starting it. For a peer upgrade, the boss's feed shows the same
messages, and says when the peer used the GitHub CLI's sign-in.

**Who built a release.** `SHA256SUMS` sits in the same release as the archives, so it
shows a download is intact, not who built it. Each release also carries
`ATTESTATIONS.jsonl`: the [GitHub artifact
attestation](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations)
of its archives' build provenance, which its release workflow signs. Before replacing
anything, `--upgrade`, idle installs and peer upgrades verify it offline with Sigstore's
public keys, which are built into Proofkin: its certificate must come from Sigstore's
certificate authority and be recorded in Sigstore's transparency log, its signed
statement must list the downloaded archive's SHA-256, and the certificate must name the
repository that built Proofkin, that repository's `.github/workflows/release.yml` and the
release's tag (`refs/tags/v0.56.0`). A release without `ATTESTATIONS.jsonl`, or with a
mismatched or forged attestation, is refused before the binary changes, with the reason:
*v0.56.0's attestation doesn't show that mcbelton/proofkin's release workflow built it: it
was built from https://github.com/other/proofkin, not https://github.com/mcbelton/proofkin;
nothing was changed*. So whoever can publish a release can't make peers install a binary
the release workflow didn't build. Releases published before attestations have none: to
go back to one, run `proofkin --upgrade-unattested 0.55.0`. It skips the check only for a
release older than the running one, still checks `SHA256SUMS` and any attestation the
release has, and agents never skip it. A private repository's attestations are signed by
GitHub, not Sigstore's public service, so they don't verify; use the installer for private
copies. You can check a download yourself with
`gh attestation verify <archive> --repo mcbelton/proofkin`.

**When Sigstore changes.** Proofkin keeps Sigstore's trusted root as data
([`trusted_root.json`](src/upgrade/attestation/trusted_root.json), in Sigstore's own
format): its certificate authorities, transparency logs and timestamp authorities, each
with the period it is trusted for, and every time an attestation gives must fall inside
those periods. Like `gh attestation verify`, it accepts both kinds of log entry: a Rekor
v1 entry with the log's signed entry timestamp, and a Rekor v2 entry, whose inclusion proof
must lead to a checkpoint the log signed, with its time from an RFC 3161 timestamp that a
trusted timestamp authority signed. Upgrades check with the root built into the binary.
The code that takes up a newer root
([`tuf.rs`](src/upgrade/attestation/tuf.rs)) accepts one only through a TUF repository, as
Sigstore publishes it: each root version must be signed by the keys of the one before and
by its own, and the timestamp, snapshot and targets metadata that list the trusted root
must be signed by the keys the newest root names. It isn't yet connected to Sigstore's
repository. When an attestation names this repository's release workflow but its log,
certificate authority, timestamp authority or bundle format is newer than the binary, as
after Sigstore rotates a key, the upgrade is refused with how to recover: *v0.56.0's
attestation names mcbelton/proofkin's release workflow, but this proofkin can't check it:
its transparency log isn't one this proofkin knows, as after a change at Sigstore. Install
v0.56.0 with the installer (...), and proofkin --upgrade works again after that; nothing
was changed*. Run the [installer](#install-no-source-code-or-rust-needed) for that version
on each machine that refuses it (`.\install.ps1 -Version v0.56.0`, or
`PROOFKIN_VERSION=v0.56.0 sh install.sh`); a boss can't do that for its peers, and
`--upgrade-unattested` doesn't help, since it installs only older releases. An attestation
naming another repository or workflow is refused as before, whatever it chains to.

**A mirror.** To have agents install only the releases your enterprise vetted, serve
copies of them from your own GitHub repository or an HTTPS address. Set
`PROOFKIN_RELEASE_SOURCE` to `owner/name` or `https://...` for everything on a machine,
`--upgrade` included, or run `proofkin plans release-source <owner/name or https://...>
--profile boss` for one agent (`default` goes back to the machine's setting, else the
repository that built Proofkin). That agent's idle installs and the releases a boss asks
it to install then come from the mirror. A mirror repository has the original releases'
tags and assets. An address serves `latest`, the tag of the release to install (such as
`v0.56.0`), and each asset at `<tag>/<file>` (`v0.56.0/SHA256SUMS`,
`v0.56.0/ATTESTATIONS.jsonl`, `v0.56.0/proofkin-x86_64-unknown-linux-gnu.tar.gz`), and
never gets a token. Either way, its archives must carry the original attestations, from
the repository that built Proofkin and its release workflow, for the version asked for:
a mirror can hold releases back but can't change or relabel them.

**A pinned version.** `proofkin plans upgrade-pin 0.55.0 --profile worker` lets a boss ask
that agent to install releases up to v0.55.0, none newer (`off` removes the pin). It
refuses a newer request without downloading anything, and both feeds give the reason:
*this agent's owner pinned it to v0.55.0 or older, so it doesn't install v0.56.0*. Its
idle installs stop at the pin too. `proofkin --upgrade` on its machine still installs the
version you name.

Tests with a fake GitHub, a test certificate authority and a test transparency log prove
these (claim UPG-4 in `evidence/claims.json`): `an_archive_with_a_valid_attestation_installs`,
`a_missing_or_mismatched_attestation_is_refused`, `the_mirror_is_used_when_set` and
`a_boss_cant_move_an_agent_past_its_pinned_version` in `tests/upgrade.rs`, and
`an_agent_finds_releases_at_the_mirror_its_owner_names` in `src/upgrade.rs`. Claim UPG-5
covers Sigstore changes: `a_rekor_v2_attestation_installs`,
`a_rekor_v2_attestation_with_a_bad_inclusion_proof_or_timestamp_is_refused` and
`an_attestation_from_an_unknown_log_or_authority_says_how_to_recover` in
`tests/upgrade.rs`, `an_inclusion_proof_leads_to_its_trees_root_only_from_its_own_leaf` in
`src/upgrade/attestation.rs`, and
`a_newer_trusted_root_through_tuf_signed_by_the_current_roots_keys_is_used` and
`an_unsigned_or_wrongly_signed_trusted_root_is_ignored` in
`src/upgrade/attestation/tuf.rs`. Their Rekor v2 attestations, timestamps and TUF
repository are built in the tests with test keys.

> **Forks or private copies:** for a private repo, the installers download through the
> GitHub CLI. If `gh` has several accounts, pick one with access:
> `.\install.ps1 -Repo <owner>/<repo> -GhUser <login>` (Linux/macOS:
> `PROOFKIN_REPO=<owner>/<repo> PROOFKIN_GH_USER=<login> sh install.sh`). GitHub shows
> private repos as "not found" to accounts without access.

**2. Install what your agent uses**

| You want to | Install |
| --- | --- |
| Run Copilot tasks | Copilot CLI: `winget install GitHub.Copilot` (or `npm install -g @github/copilot`) and a GitHub account with Copilot |
| Sign agents in to GitHub accounts easily | GitHub CLI: `winget install GitHub.cli`, then `gh auth login` per account |
| Run Claude or Codex tasks | Node.js 18+, then `proofkin setup` (installs the Claude Agent SDK and Codex SDK into `~/.proofkin/bridge`; add `--registry <mirror>` if public npm is blocked) |
| Only delegate tasks to others | Nothing else |

**3. Check, sign in, connect**

```powershell
proofkin doctor                                         # checks CLIs (Copilot's protocol too), bridge, npx and Azure sign-in (for Azure Data Explorer), internet relay, profiles
proofkin doctor --profile me                            # also the Rust toolchain of the folders whose checks run Cargo, the other tools folders' checks need (Node and its package managers, Python, Go, .NET, Java, make) with the versions their repositories ask for, Node and Playwright's browsers for e2e checks, the profile's relays, and GitHub's answers about its linked repositories (SSO, IP allow list, enterprise boundary)
proofkin auth login copilot --profile me --gh-user <github-login>
proofkin start --profile me --repo <owner>/<repo> --check test="cargo test"   # links your repository with its checks, without questions
proofkin peers id --profile me                          # send your ticket to your peers
proofkin peers allow <their-ticket> --profile me [--delegate]
proofkin --name me --providers copilot --serve
proofkin --name me --providers copilot --serve --ui     # same, in a browser UI (light/dark)
```

See [Internet P2P](#internet-p2p) for how peers find each other, [Web UI](#web-ui) for the browser app, and
[Accounts and profiles](#accounts-and-profiles) for sign-in options. Building from source
is described in the rest of this README.

> **Renamed from p2pagents.** The program is now `proofkin`, and the repository moved from
> `mcbelton/p2pagents` to `mcbelton/proofkin` (old links, clones and installers are
> redirected). Installs from before keep working as they are: while there is no
> `~/.proofkin`, profiles stay in `~/.p2pagents`, the data, repository and worktree
> folders keep their old names (`.p2pdata`, ...), every `P2PAGENTS_*` setting still
> applies when its `PROOFKIN_*` name is unset, and secrets stored under `p2pagents` in the
> OS credential store are read and copied forward, so identities (endpoint ids),
> allowlists and sign-ins stay the same. The wire protocol is unchanged too (tickets
> still start with `p2pa1`), so peers on either version work together. Remove the old
> `p2pagents` executable when you like (`%LOCALAPPDATA%\p2pagents\bin` on Windows).

## Develop Proofkin itself

To use Proofkin on your own repository, follow
[Use Proofkin on your repository in 10 minutes](docs/get-started.md) instead. This part builds,
tests and demonstrates Proofkin from its source.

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
which the demo shares read-only with boss; see [Shared folders](#shared-folders)).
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

| Tool | Version | Needed for |
| --- | --- | --- |
| Rust toolchain (`rustc`, `cargo`) via rustup | **1.94+** (Copilot SDK minimum); tested on 1.100 | Build, run, test |
| `clippy`, `rustfmt` rustup components | matches toolchain | Lint and format |
| Linker toolchain: MinGW-w64 **or** MSVC Build Tools (Windows only) | any recent | Linking; the GNU target also needs `dlltool` |
| Node.js + npm | 18+; tested on 24 | `claude` and `codex` providers (bridge), bridge tests |
| GitHub Copilot CLI + a Copilot plan | recent: one that speaks protocol v4 (`proofkin doctor` checks) | `copilot` provider (each agent runs its own instance) |
| GitHub CLI (`gh`) | 2.40+ | Recommended: easiest way to give agents different GitHub accounts |
| `curl` | any (built into Windows 10+) | Shows which GitHub login a Copilot token belongs to |
| A Claude account or Anthropic API key per profile | | `claude` provider |
| A ChatGPT account or OpenAI API key per profile | | `codex` provider |
| Git | any | Source control |
| Python 3 | any | Only for `.\scripts\p2p.ps1 live-test` |
| Internet access: outbound UDP, or at least HTTPS (443) | | Internet mode: direct QUIC when UDP works, otherwise via the iroh relays over HTTPS |

You only need the tools and credentials for the providers you enable. Rust crates
(`tokio`, `serde`, `clap`, `copilot-sdk`, ...) are downloaded by Cargo, and the
Claude and Codex CLIs are bundled inside their npm packages.

## Setup on Windows

### 1. Rust toolchain

Pick **one** option. Option A is lighter (no Visual Studio) and is what this project was
developed with.

#### Option A: GNU toolchain + MinGW-w64 (recommended, no Visual Studio)

1. Install Rust with the GNU host as default (PowerShell):

   ```powershell
   Invoke-WebRequest https://win.rustup.rs/x86_64 -OutFile "$env:TEMP\rustup-init.exe"
   & "$env:TEMP\rustup-init.exe" -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal
   Remove-Item "$env:TEMP\rustup-init.exe"
   ```

   This installs to `%USERPROFILE%\.cargo\bin` and adds it to your user `PATH`.

2. Add lint/format components:

   ```powershell
   rustup component add clippy rustfmt
   ```

3. Install MinGW-w64 (provides `dlltool`, `gcc`, `ld`):

   ```powershell
   winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
   ```

   winget adds `...\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_*\mingw64\bin` to your
   user `PATH`.

#### Option B: MSVC toolchain

1. Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   with the **Desktop development with C++** workload (MSVC + Windows SDK):

   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

2. Install Rust with the default (MSVC) host, then add components:

   ```powershell
   winget install --id Rustlang.Rustup -e
   rustup default stable-x86_64-pc-windows-msvc
   rustup component add clippy rustfmt
   ```

### 2. Node.js (for `claude` / `codex`)

```powershell
winget install --id OpenJS.NodeJS.LTS -e
```

### 3. GitHub Copilot CLI and GitHub CLI (for `copilot`)

```powershell
winget install --id GitHub.Copilot -e
winget install --id GitHub.cli -e
gh auth login                       # once per GitHub account you want agents to use
gh auth login --hostname mycorp.ghe.com   # e.g. a GitHub Enterprise Cloud account
```

You don't need to sign in to the `copilot` CLI itself; each agent signs in its own instance
(see [Accounts and profiles](#accounts-and-profiles)). Proofkin finds `copilot` on `PATH`;
set `COPILOT_CLI_PATH` to use a different binary.

Proofkin's Copilot SDK speaks protocol v4 of the Copilot CLI, and only v4, so the CLI must
be one that speaks it; `proofkin doctor` shows the protocol of the CLI agents would use and
whether it matches. The CLI updates itself, and keeps earlier versions a while:

- **An older CLI** (protocol v3, e.g. 1.0.112), such as one that `COPILOT_CLI_PATH` was set
  to when the CLI got ahead of an earlier proofkin: Proofkin tries the `copilot` on `PATH`,
  then the versions the CLI keeps, newest first, uses the first that speaks v4 and says
  which. Once the `copilot` on `PATH` speaks v4, the pin is no longer needed (Proofkin says
  so): remove `COPILOT_CLI_PATH`. If no CLI here speaks v4, Proofkin says so and what to do:
  update the Copilot CLI (`winget upgrade GitHub.Copilot` or
  `npm install -g @github/copilot@latest`) or remove `COPILOT_CLI_PATH`.
- **A newer CLI** (protocol v5): unless `COPILOT_CLI_PATH` is set, Proofkin uses the newest
  version it keeps that speaks v4, and says which.

### 4. Open a new terminal

Open a new terminal (or restart VS Code) so the updated `PATH` is picked up.

## Setup on Linux / macOS

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"
rustup component add clippy rustfmt
```

You also need a C linker (`build-essential` on Debian/Ubuntu, `xcode-select --install` on
macOS), Node.js 18+, and the Copilot CLI (`npm install -g @github/copilot` or your package
manager). On Linux the Copilot SDK also needs OpenSSL 3 development files (`libssl-dev`).

## Install the bridge (Claude and Codex SDKs)

```powershell
cd bridge
npm install
```

(From a source checkout the bridge is used in place. Installed binaries use
`proofkin setup` instead, which writes the same bridge to `~/.proofkin/bridge`.)

## Releasing

Proofkin releases itself with its own commands (see **Release notes** and **Publishing a
release** below).
`proofkin release notes --repo mcbelton/proofkin` lists what was merged since the last
release; saved as knowledge, it feeds the built-in `release` playbook, where a peer drafts
the notes and the version, you sign off on them, and the version bump (`Cargo.toml` and
`Cargo.lock`'s lines for Proofkin) merges once its CI passes. Then `proofkin release
publish` tags the bump's merge commit, but only once CI, the Windows tests and the
[UX check](#the-ux-check) passed on that commit: a failed or unfinished ux run holds the
release as a failed CI check does, and when it finds no ux run on that commit it says so
("ux has no run on commit …") and tags nothing, so nothing is published. The tag starts
GitHub Actions
([.github/workflows/release.yml](.github/workflows/release.yml)), which builds Windows,
Linux and macOS binaries and publishes their archives, each Windows build's
`proofkin.pdb` in an archive of its own (`proofkin-<target>-symbols.zip`, for
[stacks from a hung agent](#getting-a-stack-from-a-hung-agent); the install scripts and
`--upgrade` never take it), the install scripts, and a `SHA256SUMS` file covering them all.
The workflow also attests every archive's build provenance with GitHub artifact
attestations (`actions/attest-build-provenance`, signed with the workflow's identity
through Sigstore) and publishes the bundle as `ATTESTATIONS.jsonl`, which `SHA256SUMS`
covers too. Upgrades refuse an archive that this repository's `release.yml` didn't attest
for its tag (see [Install](#install-no-source-code-or-rust-needed)), so the attest step
must stay in the publish job, and a mirror must copy `ATTESTATIONS.jsonl` with the
archives.
The same tag builds the [container image](#host-on-a-vps-container-image) for amd64 and
arm64, smoke-tests it and pushes it as `ghcr.io/mcbelton/proofkin:<version>` (and `latest`
unless it's a pre-release).
`release publish` waits for that build, checks every asset against `SHA256SUMS`, and sets
the release's title (`Proofkin v0.52.0`), the accepted notes and **Latest**:

```powershell
proofkin release notes --repo mcbelton/proofkin --profile boss | proofkin kb add release-changes - --profile boss
proofkin playbook show release --set peer=alice --set folder=proofkin > release.plan  # then /plan release.plan in the boss
# once the bump merged and CI, the Windows tests and ux passed on its merge commit, with the accepted notes in notes.md:
proofkin release publish v0.52.0 --notes notes.md --repo mcbelton/proofkin --profile boss
```

Pushing a version tag yourself starts the same build, without the checks or the notes:

```powershell
# bump version in Cargo.toml first
git tag v0.1.1; git push origin v0.1.1
```

A lead can run these steps for a batch, each with your approval, and then upgrade
the peers and run the batch's live checks on them (see
[Releasing a batch](#releasing-a-batch)).

On pushes to `main` and on pull requests, [.github/workflows/ci.yml](.github/workflows/ci.yml)
runs fmt, clippy and the tests on Linux, and builds and smoke-tests the container image (on
pull requests only when what it is built from changed). On pull requests labeled `windows`,
the same `ci` run also runs the checks on Windows, so a push makes one run. A pull request
opened with the label gets them from windows.yml's own run for the label alone: `ci` skips
them as it opens, so the two runs don't cancel each other and leave a cancelled check.
[.github/workflows/windows.yml](.github/workflows/windows.yml) runs them on its own on pushes
to `main`, nightly at 03:00 UTC, on manual dispatch, and when the `windows` label is added to
a pull request (runs named **Windows tests: …**). Failures on `main` or in the nightly run
open or update the issue **Windows CI is failing on main**, and the next pass on `main`
closes it with a comment linking that run and its commit. In the same way, a failure of
`ci`'s tests or image on `main` opens or updates **CI is failing on main**, with the failing
tests, and the next pass closes it. Each of these issues, and the UX check's ([The UX
check](#the-ux-check)), opens labeled `P0`, the first of the repository's priority labels
(`P0` to `P4`; severity is `Sev1` to `Sev4`): take it before other work. CI caches the
compiled dependencies and runs the tests with cargo-nextest; see
[How long CI takes](docs/troubleshooting.md#how-long-ci-takes).

## Accounts and profiles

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
[Repository accounts](docs/repository-accounts.md). A repository on Azure Repos uses an
`az login` account or an Azure DevOps token, and its pull request steps, review rounds and the
boss's merges go through the Azure CLI; the boss merges only once the pull request's blocking
branch policies pass, and its build validations are its CI. See
[Azure DevOps](docs/azure-devops.md) for its account, the permissions it needs and the branch
policies Proofkin waits for, and [Azure Repos](docs/azure-repos.md) for each call.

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

### Sign in

| Provider | Command | What it does |
| --- | --- | --- |
| `copilot` | `proofkin auth login copilot --profile P --gh-user <login> [--host <ghe-host>]` | Uses that GitHub CLI account's token (fetched from `gh` each time the agent starts) |
| `copilot` | `proofkin auth login copilot --profile P --token [--host <ghe-host>]` | Prompts for a GitHub token (fine-grained PAT with *Copilot Requests*, or a `gho_` OAuth token) and saves it in the profile's secret store |
| `claude` | `proofkin auth login claude --profile P` | Browser sign-in (`claude auth login`) into the profile's own Claude config dir |
| `claude` | `proofkin auth login claude --profile P --api-key` | Prompts for an Anthropic API key |
| `claude` | `proofkin auth login claude --profile P --token` | Prompts for a long-lived OAuth token from `claude setup-token` |
| `codex` | `proofkin auth login codex --profile P` | Browser sign-in (`codex login`) into the profile's own `CODEX_HOME` |
| `codex` | `proofkin auth login codex --profile P --api-key` | Prompts for an OpenAI API key (saved by `codex login --with-api-key`) |
| `workiq` | `proofkin auth login workiq --profile P --tenant <id-or-domain> --client-id <app-id>` | Microsoft 365 work context: signs in to Entra ID in your browser (authorization code with PKCE, redirected to a loopback port on localhost; the address is printed too) and keeps the refresh token in the profile's secret store |
| `workiq` | `proofkin auth login workiq --profile P --tenant <id-or-domain> --client-id <app-id> --device-code` | Same, for machines without a browser: prints a web address and a code to enter on another device |
| `workiq` | `proofkin auth login workiq --profile P --cli [--account <email>] [--cli-path <path>]` | Same Work IQ, through Microsoft's Work IQ CLI instead (install it with `npm install -g @microsoft/workiq`). The sign-in finds the CLI: `--cli-path`, else `workiq` on the PATH, else in npm's global folder (`npm prefix -g`; a Node version manager such as nvm keeps that folder off the PATH), and saves where it is, so agents start the same one; only when there is none does Proofkin use `npx -y @microsoft/workiq`. It runs `workiq mcp` (with `--account <email>` when you give one; else the CLI's default account) and talks to it over stdio. The CLI signs in by itself with its own app, which your tenant's admin must have approved, and picks the tenant from the account, so Proofkin keeps no token. `auth status` names the account: the one you gave, else the CLI's default account (`workiq config show`). The CLI doesn't get the agent's provider credentials (`GH_TOKEN`, `ANTHROPIC_API_KEY` and so on). If the CLI says its EULA isn't accepted, run `workiq accept-eula` yourself; Proofkin never accepts it for you. The web UI's **Work IQ** card signs in through the Work IQ CLI too, with the same account and CLI path (see [Web UI](#web-ui)) |

Secrets are read from a hidden prompt, or from stdin when piped. Every login is verified
right away; if verification fails, that provider is signed out again.

Work IQ needs your tenant's admin to set it up first: the client app (a public client with
the delegated `WorkIQAgent.Ask` permission and admin consent, and public client flows on for
`--device-code`), billing and the Work IQ policy. Without that, sign-in fails and says what
to ask the admin for; see [docs/work-iq.md](docs/work-iq.md). The Work IQ sign-in is
checked right away against Work IQ (`tools/list`) and signed out again if that fails.

```powershell
proofkin auth status                    # every profile: which account each provider uses
proofkin auth status --profile worker1
proofkin auth logout codex --profile worker1
proofkin auth logout workiq --profile me   # removes the Work IQ account and its token
```

`auth status` also shows each profile's Work IQ account: user, tenant and connection.

### Models

Unless a task names a model, each provider runs on its own default (Copilot's is whatever
the CLI picks for the account). A profile's owner chooses, per provider, the **default
model**, **which models tasks may ask for** (one or more, or any the account offers), the
**reasoning effort** tasks work at and **which efforts they may ask for**, and the
**context window** tasks run on and **which windows they may run on**. Peers then pick
only from those. In the web UI, **Models…** on the This agent card does it: the models the
account offers, by vendor, with their cost multiplier and the reasoning levels each
supports, to tick (Claude and Codex don't list theirs: name them), and the levels to tick.
Each digital worker has its own **Models…** in the Digital workers list. Or from the CLI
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
[fallback](#the-agent-factory) to another model, that one's). A task runs on `max`, the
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
supports, its defaults selected (the default level as the model takes it). For *Any peer*
or a squad it lists what their peers allow together. The result names the model that did
the work, its effort and the context window it ran on, as its provider says it, e.g.
`claude-opus-5.5 (max reasoning, 1M context)`, and so does the signed output's model line
(`` **Model** `claude-opus-5.5` (copilot), max reasoning, 1M context ``). The task's usage
records the window in tokens and Copilot's tier, so cost reports can tell runs on larger
windows apart (see [audit log](#audit-log); test
`lib::llm::a_tasks_usage_records_the_context_window_and_tier_it_ran_on`).

### Example: two workers on two accounts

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

**Resource floors.** A worker also looks at what its machine has left before it starts work.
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

**A task budget for the machine.** Set `PROOFKIN_MACHINE_TASKS` to the same positive whole
number in the environment of each worker on a machine to cap the tasks they run at once,
all together, for example `3`. They share it through `check-slots/task-N.lock` in the
Proofkin home, as they share check slots. Without it, each worker runs as many tasks as its
own slots allow. A task past the budget waits next in line saying **waiting for a free slot
on this machine: 3 of 3 in use**, and starts when a task ends on any of the workers.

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
from its next pass ([Housekeeping](docs/housekeeping.md#the-four-limits)).

**Whose priority jumps its queue.** `--honor-priority own` (the default) lets only your own
bosses' plan priority above normal start their tasks ahead of other bosses' tasks waiting
for the agent's slots; another person's boss's tasks wait there as normal among the others'
([plan priority](#plan-priority)). `--honor-priority all` lets every boss's count. It is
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
tasks use of your accounts](#peer-usage).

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
resumable work uses ([Housekeeping](docs/housekeeping.md) says what it removes, when, and what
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
([more](docs/housekeeping.md#proofkin-worktrees)).

**Updating Rust dependencies.** When a plan step adds or changes a crate in `Cargo.toml`,
put `deps` first in `verify=`, for example `verify=deps,fmt,clippy`. After the model edits
the manifest, the worker's runtime runs `cargo metadata --format-version 1` in the step's
worktree, without `--locked` and with the same network access as the folder's other
checks. Cargo updates `Cargo.lock` without building anything and keeps unrelated locked
versions. The runtime runs `deps` before any other check, even if it is listed later, and
commits the updated lockfile with the step's work. The model can build its change before
it finishes: in a step checked with `deps`, its `run_check` tool (**Checks while it
works**, below) runs `deps` first when a `Cargo.toml` in the workspace changed since `deps`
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
its machine's, see [Slow work and overload](docs/troubleshooting.md#slow-work-and-overload).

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
someone is at the machine, so a peer that is [another person's](#another-persons-peers) gets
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
model](#drafting-a-plan-with-a-model)) is told each connected peer's capacity. Drafting and
the leads are told to:
- prefer a squad to a pinned `@peer` unless the plan needs one machine;
- stagger heavy steps (long or memory-hungry checks) rather than start them together on one
  machine;
- say in the plan's `about:` why work goes where it does.

The boss reviews its peers' machines every minute. It proposes a change at most once an
hour per peer, in two cases:
- **Pressure.** Work on a machine waited for memory, disk or the processors 3 times in the
  last hour, or 2 of its checks are running past twice their usual time. The boss proposes
  a machine task budget one less than the most tasks that ran at once under that pressure
  (while the machine was past a floor or its ceiling, or, when only checks running long put
  it under pressure, now), so that it would have run fewer. It proposes none when at most 1
  task ran at once (a single task's pressure is the task's, not the budget's), or when the
  machine already works within that budget or a lower one: its task budget, or without one
  its agents' slots, leaving out paused agents. A machine under pressure gets no slot more.
- **The hourly review.** A peer's tasks waited for its slots in at least half of 10 or more
  looks while its machine stayed within its limits. The boss proposes one slot more.

Each proposal comes with its evidence, for example *the machine of w1 and w2: memory went
under 2 GiB 4 times in the last hour while 3 tasks ran at once; suggest a machine task
budget of 2*. It goes to the boss's feed and to the machine's card under **Connected
peers**. The card shows what was proposed, the evidence, the limits it changes, when, and
what became of it: *Applied within w1's owner's ranges*, *Sent to w1's owner to apply on its
own page: …* or *Not sent: …*.

The boss applies a proposal itself only when both of these hold:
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
it: the [stand-in](#stand-in)'s replies, its default label, its digest and Try it call you by
it. It isn't the profile's name, so it renames nothing. `proofkin profile set name ""` clears
it: then they use the display name of your Work IQ account, or else the profile's name. The
web UI sets it in **Settings › This agent › Your name**.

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

### Digital workers

A **digital worker** is an autonomous agent with no identity of its own: it works on the
accounts of the person (profile) who created it, its **owner**.

```powershell
proofkin worker create tester --owner alice --role "test engineer for the parser" `
    --providers copilot --folder app --start-with-owner   # alice's agent runs it
proofkin --name tester --providers copilot --serve     # or run it yourself, on alice's Copilot sign-in
proofkin worker list --owner alice
proofkin worker remove tester                           # delete it
```

In alice's [web UI](#web-ui), **Digital workers** does the same: **New worker** names it,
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
**Delete** removes the worker and its identity.

- The worker is its own peer: its own key, allowlist, [shared folders](#shared-folders),
  hourly limits and [audit log](#audit-log). Peers allowlist it like any agent, and alice
  decides who may delegate to it and which folders it shares.
- It has **no accounts**: Copilot, Claude and Codex run with the owner's sign-in, in the
  worker's own private provider homes. `auth login`/`logout` are refused for workers, and
  `auth status` shows whose accounts they use. A worker can't own another worker.
- With `worker create --workiq`, the worker can use the owner's
  [Work IQ](#microsoft-365-work-context-work-iq) sign-in. While it serves tasks, its owner can
  ask it questions in **Chat** without setting up a folder's MCP server. The worker can read
  Microsoft 365 for those questions, but can't make changes.
- Peers see `[digital worker of alice: test engineer for the parser]` next to it, and the
  role is given to the model with every task the worker runs.
- `worker create` allowlists the owner on the worker (tasks in its data folder, and in the
  `--folder` ones, which the worker shares as the owner does: same path, most access and
  checks) and the worker on the owner (chat only). Widen either with `peers allow`.
- **Run by its owner:** a worker that starts with its owner (`--start-with-owner`, or
  started from the web UI) runs as a background agent of the owner's agent, with the
  providers it was created with, and dials it. Its output is in `agent.log` in its
  profile folder. The owner's agent keeps it supervised
  ([#855](https://github.com/mcbelton/proofkin/issues/855)):
  - **It stops with its owner.** It reads its input, which the owner's agent holds, from
    the moment it starts, and stops cleanly when that input closes: when the owner's
    agent stops, or ends any other way, even killed. One still running 30 s after its
    input closed (stuck while it stops) ends itself, writing `the owner's agent closed
    this digital worker's input 30 s ago, and it hasn't stopped since: ending it` to its
    `agent.log`. A worker started independently without a terminal keeps running if its
    standard input closes.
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
- **Deleting** a worker (`worker remove`, `profile delete`, or **Delete** in the web UI,
  which stops it first) deletes its key, allowlist, folder settings and audit log, and
  takes it off its owner's allowlist and out of its squads (a squad left empty goes). Its
  data folder stays. Stopping a worker waits (up to 5 seconds) until its process has let
  go of its profile, so the web UI deletes a running worker in one go; one whose process
  didn't end isn't deleted, and the web UI says so. A worker running outside its owner's
  agent isn't deleted until it stops. A factory agent's deployment on it ends (the agent
  and its releases stay; see [Agent factory](docs/agent-factory.md)).
- Work stays private unless shared: a peer reaches only the folders the worker or owner
  explicitly shares with that peer.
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
  (90) are removed. A task from another person's agent that carried their topics or skills
  adds no lesson until the worker's owner lets its memory learn from it
  ([what a peer keeps](docs/knowledge-sharing.md#6-on-the-peer-that-gets-it)). The topics you
  copy here aren't held to their [sharing scopes](docs/knowledge-sharing.md), which govern
  what plan steps send, but [your decisions](docs/owner-decisions.md) are refused while they
  are private, and as the `--lessons` topic. With no options it shows the memory; `--off`
  clears it. It takes effect when the worker next starts.

**Stand-in** (designed, not built yet): a personal AI assistant that answers for you in
Microsoft Teams while you're away, from knowledge topics you choose, always labeled as an AI
acting for you, or tells people their question is saved for you. When you're back, a digest
shows what it answered and what's waiting. It runs on your own agent, with your own Microsoft
365 sign-in. See [docs/stand-in.md](docs/stand-in.md), tracked in
[#824](https://github.com/mcbelton/proofkin/issues/824).

## Internet P2P

Agents connect with [iroh](https://iroh.computer):

- **Identity:** each profile has an ed25519 key, created on first use and kept in its
  secret store. Its public half, the **endpoint id**, is the agent's address. QUIC/TLS
  proves every connection really comes from that key. `proofkin peers rotate-key` replaces
  it, and a recovery key kept offline revokes it
  ([Rotating and revoking keys](#rotating-and-revoking-keys)).
- **Reachability:** agents behind home or office NAT connect directly using UDP hole
  punching; if that fails, traffic goes through public iroh relays over HTTPS (still
  end-to-end encrypted; the relay can't read it). Agents are found by endpoint id through
  iroh's DNS address lookup, so nobody needs a public IP or open ports. A profile can name
  self-hosted relays and lookup instead of n0's public ones
  ([Enterprise networks and GitHub policies](#enterprise-networks-and-github-policies)).
- **Allowlist (mutual):** an agent only opens ordinary peer connections to or from keys on
  its profile's allowlist (`<profile>\peers.json`). Unknown keys are refused
  (`! refused connection from <id>`). Both sides must allowlist each other.
  The separate [invite exchange](#add-a-worker-on-another-machine) can add a new key, and
  the [key exchange](#rotating-and-revoking-keys) can move an entry to the key its old key
  names, or drop it.
- **Delegation rights:** a peer may make your agent run LLM tasks (on your accounts) only if
  you allowed it with `--delegate`, and at most `--tasks-per-hour` (default 20, or 5 for
  [another person's peer](#another-persons-peers)) per hour, within the
  [caps](#peer-usage) you set it per day and per month.
- **Discovery:** connected agents share each other's addresses; an agent auto-dials every
  allowlisted peer at startup and every 30 seconds, so the mesh reforms after restarts.

<a id="peer-usage"></a>**What peers' tasks use of your accounts.** A peer that may delegate
runs its tasks on your model accounts. Your agent records, per peer and day (this machine's
calendar), the tasks it ran for it, their model use as the provider reported it (tokens read
and written, GitHub Copilot premium requests, cost) and the time they took, in
`<profile>\peer-usage.json`, keeping about three months. `proofkin peers usage --profile P`
shows each peer's use today, this month and in the last 7 days, with its caps:

```text
profile 'alice': what peers' tasks used of its model accounts
  bob  6f1c2a9e0b
    today         3 tasks · 41,200 tokens in (30,000 cached), 2,050 tokens out, 3 premium requests · 6 minutes
    this month    52 tasks · 690,000 tokens in (512,000 cached), 31,400 tokens out, 52 premium requests · 1 hour 40 minutes
    last 7 days   12 tasks · 160,000 tokens in (118,000 cached), 8,100 tokens out, 12 premium requests · 25 minutes
    caps          20 tasks a day, 5,000,000 tokens a month
```

In the web UI, each peer under **Settings > Peers and allowlist > Allowlist** says what its
tasks used today and this month, and its caps. Every 7 days the feed sums up who used how
much of your accounts in the week before, for example **In the last 7 days, peers' tasks
used your accounts: bob: 12 tasks · 160,000 tokens in (118,000 cached), 8,100 tokens out, 12
premium requests · 25 minutes; carol: 1 task · 40 seconds**. A week in which no peer ran a
task has no summary.

**Caps.** You can cap what a peer's tasks use per day and per month (this machine's
calendar), in tasks, in tokens (read and written) and in GitHub Copilot premium requests:

```sh
proofkin peers caps bob --tasks-per-day 20 --tokens-per-month 5000000 --profile alice
proofkin peers caps bob --profile alice         # show bob's caps
proofkin peers caps bob --off --profile alice   # remove them
```

The options are `--tasks-per-day`, `--tasks-per-month`, `--tokens-per-day`,
`--tokens-per-month`, `--requests-per-day` and `--requests-per-month`. The caps you give
replace the peer's caps, and a cap of 0 refuses all its tasks. In the web UI, **Usage caps…**
on a peer in the allowlist sets the same caps, each empty field no cap. A running agent
applies them to the peer's next task. Tasks still running count toward the task caps;
tokens and premium requests count once a task finishes, so tasks already running when a
peer reaches a cap on them may still go past it. At a cap, your agent refuses the peer's new
tasks before they run, saying why, for example **alice refused the task: bob reached its cap
of 20 tasks a day on alice's accounts; its tasks are taken again tomorrow**, and tells you in
the feed, once per cap and day or month: **bob reached the cap of 20 tasks a day you set on
its use of your accounts: its tasks are refused until tomorrow**. Refused tasks count for
nothing, and other peers' tasks still run.

A dropped connection doesn't fail tasks at once. If a connection is replaced (for example
both peers dialed each other at once) or comes back after a drop, running tasks carry on
and their results arrive over the new connection. After 2 seconds the peer shows as
disconnected and its tasks say they are reconnecting (a connection back to it still in
its handshake is waited for first, up to 10 seconds). A plan checked or started meanwhile
(`/plan`, the web UI, MCP, A2A or a team step) waits for a peer that is reconnecting, up to
the same 10 seconds, instead of finding it not connected.

Connected peers show the Proofkin version they announce in the web UI's **Peers** list
and in `/peers`. An earlier release is marked **older than this boss**. For an older
peer running v0.39.0 or later that allows requests from this boss, choose
**Upgrade to vVERSION** or run `proofkin peers upgrade <name> --profile boss` to ask
it once to install the boss's exact version. If the peer hasn't allowed the boss,
the card and command say how to turn on permission (the button and the hint are under
the card's **Details**). On a peer from before v0.39.0,
run `proofkin --upgrade` on the peer, then restart its agent instead.

In the peer's web UI, find the boss in **Allowlist**, choose **Change…**, turn on
**Let boss upgrade this agent**, and save. Or run `proofkin peers upgrades boss on --profile worker`
on the peer's machine. Turn the setting off to withdraw permission. Neither change needs a
restart. Only allowlisted peers can get this right. It's off by default, including when you
accept the defaults in `proofkin join`; that review asks about upgrades separately.
An allowed peer keeps taking tasks while it waits for an idle moment, for up to six hours.
It checks the release download for its platform, tries the new binary, and restarts with
the same arguments. If a sign-in service runs the agent, the service starts the new binary.
A terminal agent started by hand keeps serving after the shell takes back its input;
it prints its new process ID. You'll see **Upgrading when idle** on its card and the request,
result and restart in both feeds. If the peer doesn't answer within 10 seconds, the boss's
feed says so and tells you to run `proofkin --upgrade` on the peer. Source builds can't
replace themselves. Peers that don't report a version are treated as up to date for routing.

A newer release replaces a request the peer is still waiting on: when a boss on v0.53.0
asks a peer waiting to install v0.52.0, the peer waits for v0.53.0 instead, so it installs
one release, not two, and the feeds say **worker will upgrade to v0.53.0 when idle (instead
of v0.52.0)**. If another boss had asked for v0.52.0, its feed says its request was
replaced. A request for the same or an older release is refused as before (**this agent
already has an upgrade request**). The boss's request keeps the time of the first one, and
the peer's card says how long it has waited (**upgrading to v0.53.0 when idle · waited
1 h 5 min**).

A busy peer may never be idle. Once its request has waited an hour, the boss **drains**
it: no new squad, `#any` or fallback steps go to it, so its accepted work ends and it
can upgrade. Steps named for it (`@worker`) and the work it already has go on. So does
work that follows its own and only it can run: the pull request step for a branch it
holds, and the step following its open pull request again (its CI-fix, conflict and review
rounds). That step's card says **worker is draining to upgrade to v0.53.0, but takes this
step: only it holds its branch**. A pull request another member can take over goes there
instead. The peer's card says **draining to upgrade to v0.53.0 · 2 steps left** (this
boss's steps it still has),
the feed says so once, and a squad whose only members drain waits, saying why. The drain
ends when the peer upgrades or its request ends. Change the time with
`proofkin plans upgrade-drain <minutes> --profile boss`, or turn draining off with
`proofkin plans upgrade-drain off --profile boss`.

**Upgrade now** on the card, offered when the peer lets this boss control it, does what
`proofkin --upgrade` does on the peer, after asking: the peer stops the tasks it runs for
peers, installs the boss's release and restarts, without waiting for an idle moment (work
of its own still ends first). A peer that doesn't let the boss control it refuses.
What to check after an upgrade or a restart is in
[After a deploy or upgrade](docs/troubleshooting.md#after-a-deploy-or-upgrade).

<a id="shared-install-upgrades"></a>

**Agents that share one install.** Several agents may run from one install's binary, such
as profiles on one machine started from the same `proofkin`. When a boss asks them to
upgrade together (by hand, with automatic peer upgrades or with a lead's `upgrade_peers`),
they all end on the boss's version, and the release is installed once:

- An agent whose install's binary already runs the version asked for, as when another
  agent of the install just installed it, restarts onto it without looking the release up,
  downloading or installing it again. Both feeds say so: **worker upgraded to v0.53.0; its
  install already had this release, so it restarts onto it without downloading it again**.
- An agent that finds another proofkin process installing a release there waits for it, up
  to 2 minutes, then restarts onto the release it installed. If that isn't the version it
  was asked for, it goes on and installs that version as usual. If the 2 minutes pass
  first, it refuses with **`<path>` is being upgraded by another proofkin process; try
  again**.
- When a peer refuses with that "try again", the boss asks it again by itself after 30
  seconds, up to 3 times, the same way it asked (**Upgrade now** stays now). Its feed shows
  each retry: **Will ask worker again to upgrade to v0.53.0 in 30 s (retry 1 of 3): another
  proofkin process was upgrading its install**, then **Asked worker to upgrade to v0.53.0
  (retry 1 of 3)**. If the third retry is refused too, it stops and says **Stopped asking
  worker to upgrade to v0.53.0: another proofkin process was still upgrading its install
  after 3 retries**; ask again once nothing installs there. A peer that runs the version
  by the time a retry is due isn't asked again, nor one someone asked again meanwhile (that
  request stands); one that is gone gets **Could not ask
  worker again to upgrade to v0.53.0: worker is not connected**. A retry still waiting
  when the boss restarts isn't made. Other refusals aren't asked again, including GitHub's
  limit on requests (**…or try again then**), which 30 seconds wouldn't change.

`proofkin --upgrade` on the command line doesn't wait: it still refuses at once while
another process installs there. Tests
`two_agents_of_one_install_asked_together_both_end_on_the_new_version` and
`an_agent_asked_for_the_version_its_install_has_restarts_without_downloading` in
`tests/upgrade.rs`, `an_agent_waits_for_another_install_up_to_the_limit_then_finds_its_release`
in `src/upgrade.rs`, and
`the_boss_asks_again_after_a_try_again_refusal_and_stops_after_the_last_try` in
`src/agent/peer_upgrade.rs` (claim UPG-SHARED-INSTALL).

While a peer installs an upgrade (10 to 15 seconds), it refuses new tasks with **This agent
is installing a Proofkin upgrade; try again shortly**, a machine stop. A plan step it
refuses so doesn't fail: it waits for the peer to come back, up to the plan step's grace
for a lost connection (15 minutes, below), and is then sent again. Its card says
**waiting for worker to finish installing a Proofkin upgrade; waiting up to 900 s for it
to come back**. A squad step that isn't tied to that peer may go to another member
instead. If the peer doesn't come back in time, the step fails with a machine stop
(**worker was installing a Proofkin upgrade and didn't come back within 900 s**), so the
boss [resumes the plan by itself](#what-the-boss-does-by-itself). The boss knows this
refusal from peers on older versions too, by its words. Tests
`a_plan_step_refused_by_a_peer_installing_an_upgrade_waits_and_goes_once_it_is_back`
and `a_plan_step_whose_peer_stays_away_after_its_upgrade_fails_as_a_machine_stop` in
`tests/upgrade.rs`, and `an_older_peers_upgrade_refusal_is_a_machine_stop` in
`src/plan.rs` (claim UPG-1264).

The **task grace** is 60 seconds by default (`PROOFKIN_TASK_GRACE_SECS`). Every confirmed
reconnect ends the outage; a later drop gets its own grace. Only awake time counts, so
sleep doesn't use up a peer's grace. If the peer stays away, the ordinary tasks you gave
it fail and the ordinary tasks it gave you stop. The worker's activity and the stopped
task's result say **stopped: boss was gone for 60 s**, rather than **cancelled by boss**,
which means the requester actually sent a cancellation.

For a **plan step**, the requester waits up to 15 minutes of its own awake time for the
worker to reconnect before failing the step. If the requester drops instead, the worker
keeps running the step within its own limits for up to 24 hours without the requester.
The worker keeps the step's result for 24 hours after it finishes. When the requester
reconnects and sends the same request, the worker sends the latest progress or the
kept result without starting over. If the requester reconnects but doesn't ask again
within two minutes, the worker stops the step with **stopped: boss no longer waits for
it**. If the requester stays away for 24 hours, it says **stopped: boss was gone for 24 h**.

An agent that stops on purpose (Ctrl+C, or **Stop** on a digital worker) says so first:
the tasks it runs for you fail at once ("worker stopped before it finished the task"),
and it cancels the tasks it gave its peers, except requests saved to
[resume a plan after restart](#plan-resume). A plan's steps on it move at once
([A gone peer's steps](#plan-gone-peer)).

### Running an agent unattended

On the agent's machine, sign in as the profile's owner and install a sign-in service.
It uses the Proofkin binary you run this command with, so use the installed copy. No
administrator rights are needed. Give the usual agent start options after `--`, without
`--profile`; the service adds it. If you omit `--name`, it uses the profile name.

```powershell
proofkin service install --profile worker -- --ui --ui-port 7420
proofkin service status --profile worker
proofkin service uninstall --profile worker
```

Add options like `--providers copilot --serve` if the agent normally takes tasks from
peers. Run install again to replace the saved options. Install first checks that the
service, which runs the agent with `PROOFKIN_HOME` set to the profile's home, finds the
endpoint id `proofkin peers id --profile worker` gives; otherwise it refuses and shows both
ids. If the profile already has an agent
running, stop that copy to let the service take over. The service doesn't open a browser;
run `proofkin open --profile worker` to open its web UI. The service restarts the agent
after a failure (waiting from 5 seconds up to 5 minutes between repeated failures) or an
upgrade, but not after a clean exit. Its standard output and errors go to `service.log`
in the profile folder. Proofkin rolls that file at 10 MB, keeping one copy as `service.log.1`.
Status checks the scheduler, lists the saved options and says whether the agent is running.
Uninstall stops the service and removes the entry and saved options, not the profile or its log.
Uninstall the service before deleting the profile.

The service uses the `PATH` from the shell you install it from, followed by any additional
entries from the scheduler. Run install again after moving tools such as Node.js, `gh`, or
the Copilot CLI so the service can find them.

Windows uses a Task Scheduler task, Linux a systemd user unit, and macOS a LaunchAgent.
On Windows, nothing opens at sign-in. An entry installed by v0.42.0 briefly opens a
terminal window until you run `proofkin service install` again for that profile with
the same start options.
On Linux, if the service should run before you sign in or after you sign out, run
`loginctl enable-linger` yourself if your system allows it. Proofkin doesn't enable lingering.

### Online, paused or offline

In the peer's web UI, find the boss in **Allowlist**, choose **Change…**, turn on
**Let boss set this agent's availability**, and save. Or run `proofkin peers control boss on`
on the peer. Either way, no restart is needed. Your digital workers already let you do this.
A grant covers availability and limits (**Let boss change this agent's limits, within your
ranges**; see `proofkin agent limits`). To grant only one, turn off the other in the
dialog, or run `proofkin peers control boss on --availability` (or `--limits`). A grant for
availability only refuses limit changes, and the boss's card then offers no **Machine
limits…**; one for limits only refuses availability changes. Grants made before keep both,
bounded by the owner's ranges.
While your request is still in effect, the boss shows
**paused at your request** or **offline at your request**.
If the peer's owner paused it instead, it says **paused by its owner**.

A controlled peer in standby won't take new work. The boss refuses tasks with
**offline (standby)** when it didn't request the change. Plan steps wait for the peer
to come back online; squads and automatic resume use the same reason. When you choose
**Offline when idle**, the feed says the peer is going offline when idle, with any
steps left, then that it went offline.

Plans can make the same requests. `night offline @belton-devbox` waits for running steps
to finish and succeeds when the peer is on standby; `night offline @belton-devbox now`
stops those steps so they can resume automatically when the peer comes back online.
The step card names the action and peer, for example **Step night · Take offline → belton-devbox**.
The peer's audit log names the plan run and step that asked.

For a peer reporting **restarts on its own**, a sign-in service keeps its agent running.
**Offline** still leaves it on standby so **Online** can bring it back; it doesn't stop
the process or remove the service. Only the owner on that machine can install or remove
the service. There's no listener that lets the boss start a stopped process remotely.

Without control permission, a peer card has no **Availability** menu or **Machine limits…**,
and a line under its actions says why and how to allow them, for example: "belton-devbox2
doesn't let this boss set its availability or its limits. To allow it, run
`proofkin peers control boss on --profile <its profile>` on it (add `--limits` or
`--availability` for only one)." The card fills in your boss's name. When a grant covers
only one of them, the line names the one it doesn't cover. The card offers **Pause** only if
the peer serves a provider, shares a folder with you, or can answer your chat questions. As
its title says, **Pause** only stops your agent from sending it new work: the peer isn't
told, and its own availability doesn't change. **Paused by you** means just that. The card
keeps **Resume** for a peer you paused this way, even if it no longer offers work.

### Connect two machines

```powershell
# Alice (machine A), runs a worker that serves Copilot
proofkin auth login copilot --profile alice --gh-user alice
proofkin peers id --profile alice          # prints alice's endpoint id + ticket; send it to Bob

# Bob (machine B, anywhere on the internet)
proofkin peers id --profile bob            # send bob's ticket to Alice
proofkin peers allow <alice-ticket> --profile bob

# Alice allowlists Bob and lets him delegate up to 10 tasks per hour
proofkin peers allow <bob-ticket> --profile alice --delegate --tasks-per-hour 10

# start both; they find each other by key, no IPs or --peer needed
proofkin --name alice --providers copilot --serve        # machine A
proofkin --name bob                                      # machine B
```

Then on Bob's agent: `/delegate copilot@alice <prompt>`. It runs in Alice's shared
`.proofkin-data` folder, read-only; see [Shared folders](#shared-folders) to share a repository.

A ticket (`p2pa1...`) contains the endpoint id, a suggested name and known addresses. A
bare endpoint id works too (add `--name`). A running agent prints its ticket at startup and
with `/ticket`.

| Peers command | Description |
| --- | --- |
| `proofkin peers id --profile P` | Show P's endpoint id and ticket |
| `proofkin peers allow <ticket-or-id> --profile P [--name N] [--other-person\|--no-other-person] [--delegate [--access LEVEL [--allow-shell]] [--share data,FOLDER]] [--tasks-per-hour N] [--m365 LABELS\|off [--m365-tools]] [--github LOGIN\|--no-github] [--agents NAMES\|--no-agents]` | Allowlist a peer (re-run to change its rights). `--other-person` marks it as another person's machine, which gets [least privilege by default](#another-persons-peers) and needs `--allow-shell` for `--access full`; `--no-other-person` marks it as one of yours; without either the mark is kept. `--m365 General,Public,unlabeled` lets it receive Microsoft 365 content with those labels, `--m365-tools` lets its tasks use your Work IQ (read only), `--m365 off` removes the grant; without `--m365` a grant is kept. `--github` sets the login its owner says it has: it is shown, and flagged when it disagrees with the account the peer proves ([Proven GitHub accounts](#proven-github-accounts)); [pull request steps](#pull-request-steps-opening-the-pull-request-from-the-plan) ask the proven account to review. Without it a login set before is kept |
| `proofkin share add <name> <folder> --profile P [--access LEVEL] [--worktrees] [--tasks N] [--check NAME=COMMAND ...]`, `share list`, `share tasks <name> <N or any>`, `share checks <name> --ci NAMES`, `share checks <name> --detect [--try] [--yes]`, `share checks <name> --try`, `share remove <name>` | Folders peers' tasks may use ([Shared folders](#shared-folders)), with optional per-task git worktrees, task limits and checks ([EDD with agents](#evidence-driven-development-with-agents)), the checks their pull requests' CI also runs, the checks their files propose, and trying checks once on the default branch ([Proposed checks](#proposed-checks-and-try-checks)) |
| `proofkin share reviews <folder\|owner/repo> on\|off --for boss[,carol] [--engine skill:code-review\|skill:<custom>\|agent:<role>\|copilot-review] [--model M] [--approve off\|ask\|auto [--never-approve GLOBS] [--max-lines N] [--per-hour N] [--comment-only] [--confirm-person LOGINS]] --profile P` | Review those peers' pull requests on that repository with your own GitHub account; off by default ([peers that review](#pull-request-steps-opening-the-pull-request-from-the-plan)). `--approve` also approves them, by asking you or automatically on conditions; off by default. `--comment-only` posts the automatic decisions as comments, never approvals; `--confirm-person` confirms `auto` for another person's agent |
| `proofkin share approve-auto [allowed\|forbidden] --profile P` | Allow or forbid this profile's automatic approvals (`--approve auto`), or show whether they are allowed and what forbids them. `forbidden` turns every `auto` into `ask`. An enterprise forbids them with `PROOFKIN_APPROVE_AUTO=forbidden` or a managed settings file ([peers that approve](#pull-request-steps-opening-the-pull-request-from-the-plan)) |
| `proofkin peers list --profile P` | List allowlisted peers and their rights, who paused them (owner pauses are live), the GitHub account each proved and when (a typed login that disagrees is flagged), why one is paused until it proves its account again, explicit another-person marks, and ignored peer IDs |
| `proofkin peers control <name> on\|off [--availability] [--limits] --profile P` | Let this peer set P's availability and change its limits within P's ranges, or withdraw that permission (off by default); `--availability` or `--limits` grants only that |
| `proofkin peers pause <name> --profile P` | Ask a controlled peer to pause (**paused at your request**); otherwise privately stop sending it new work from P (**paused by you**) |
| `proofkin peers offline <name> [--now] --profile P` | Put a controlled peer on standby or stop a digital worker; finish accepted work first unless `--now` |
| `proofkin peers online <name> --profile P` | Bring a controlled peer back from standby or pause, or start a digital worker |
| `proofkin peers resume <name> --profile P` | Let P send new work to that peer again if its owner hasn't paused it |
| `proofkin peers ignore <id> --profile P` | Refuse that full endpoint ID without a notice; `peers allow` clears the ignore |
| `proofkin peers upgrades <name> on\|off --profile P` | Allow or refuse upgrade requests from this peer (off by default) |
| `proofkin peers own <name-or-id> on\|off --profile P` | Mark that peer as one of your own machines or agents, or take the mark back ([Your own peers](#your-own-peers)): your own peers get your linked repositories' folders without a GitHub check, also one a check suspended ([Linked repositories follow GitHub's permissions](#linked-repositories-follow-githubs-permissions)), and your MCP servers, Microsoft 365 grants and automatic approvals without being named or confirmed; on also takes back a mark that it is another person's. The web UI's **Change…** sets it at once |
| `proofkin peers machine-readings <name> on\|off --profile P` | Share this machine's processor, memory and disk readings and their last hour with another person's peer, or stop (off by default; your own peers always get them). Without them it gets only free task slots and whether there's room ([Another person's peers](#another-persons-peers)). A running agent uses it after it restarts; the web UI's **Change…** sets it at once |
| `proofkin peers upgrade <name> --profile P` | Ask a connected older peer to install this agent's exact version |
| `proofkin peers github <name-or-id> <login>\|--off --profile P` | Set (or forget) the GitHub login an allowlisted peer's owner says it has, without changing its rights. It is only shown: pull request steps ask the account the peer proves |
| `proofkin peers verify <name-or-id> --profile P` | Check that peer's GitHub account now through the running agent: a connected peer proves it again; for one that isn't connected, GitHub is asked whether it still finds the account it proved |
| `proofkin peers mine [--add ACCOUNT] [--remove ACCOUNT] --profile P` | List or change your own GitHub accounts (`LOGIN` on github.com or `HOST/LOGIN`; a personal and an enterprise one, say): a peer that proves one of them is your own machine |
| `proofkin github signing-key [--add] --profile P` | Show the SSH signing key P's agent proves its GitHub account with (made on first use); `--add` registers it to the account as a signing key (needs `proofkin github grant admin:ssh_signing_key`) |
| `proofkin peers usage --profile P` | Show what each peer's tasks used of P's model accounts today, this month and in the last 7 days (tasks, tokens, premium requests, cost and time), with its caps ([usage and caps](#peer-usage)) |
| `proofkin peers caps <name-or-id> [--tasks-per-day N] [--tasks-per-month N] [--tokens-per-day N] [--tokens-per-month N] [--requests-per-day N] [--requests-per-month N] [--off] --profile P` | Show a peer's caps, set them (they replace its caps; 0 refuses all its tasks) or remove them with `--off`. A running agent applies them to the peer's next task; past a cap, its new tasks are refused and you are told |
| `proofkin peers remove <name-or-id> --profile P` | Remove a peer |
| `proofkin peers revoke <name-or-id> --profile P` | Drop a peer at once and tell it: its key is ignored from then on, its connections close, and its owner's feed says P dropped it |
| `proofkin peers rotate-key [--grace 24h] --profile P` | Replace P's identity key: each allowlisted peer moves its trust, with its grants, to the new key, and the old key works there until the grace period ends ([Rotating and revoking keys](#rotating-and-revoking-keys)) |
| `proofkin peers recovery-key --out FILE --profile P` | Make P's recovery key, once, when you set P up; keep the file offline |
| `proofkin peers revoke-key --recovery-key FILE [--profile P] <ticket-or-id>...` | Revoke the key that recovery key recovers on each named peer, from any machine with the file; `--profile` reaches them through P's own relays and lookup |
| `proofkin invite [NAME] --profile P [--share FOLDER[=OWNER/REPO]] [--check NAME=COMMAND] [--model MODEL] [--effort LEVEL] [--expires TIME]` | Make a single-use invite and print its `proofkin join` command |
| `proofkin invite --list --profile P` | Show invite names, status, and expiry, not their codes |
| `proofkin invite --revoke NAME --profile P` | Take back an invite without removing a peer that already joined |
| `proofkin join <CODE> [--profile NAME] [--yes] [--start]` | Review a machine invite, set up a worker, and optionally start it |

**LAN or VPN without internet services:** `--network local --listen <IP:PORT>` uses direct
IP connections only (no relays, no DNS lookup); exchange tickets from running agents
(`/ticket`), since they contain the IP addresses. The allowlist works the same.

Internet mode uses the public relay and DNS lookup services run by n0 (iroh's maintainers)
for connection setup. They see endpoint ids and IP addresses, never message contents. To
keep those on your own servers, run iroh's relay and lookup yourself and name them with
`proofkin network set` ([Enterprise networks and GitHub policies](#enterprise-networks-and-github-policies)):
the profile's agents then never contact n0's services.

### Enterprise networks and GitHub policies

Enterprise networks often don't allow endpoint ids and addresses to reach a third party,
and enterprise GitHub adds refusals of its own. Proofkin handles both.

**Self-hosted relays and lookup.** Run [`iroh-relay`](https://github.com/n0-computer/iroh/tree/main/iroh-relay)
and [`iroh-dns-server`](https://github.com/n0-computer/iroh/tree/main/iroh-dns-server) on
your network, then name them in each profile, on every machine:

```powershell
proofkin network set --profile alice --relay https://relay.corp.example `
    --lookup https://dns.corp.example/pkarr --lookup-domain dns.corp.example
proofkin network show --profile alice    # self-hosted: relays https://relay.corp.example; lookup ...
proofkin network clear --profile alice   # back to n0's public relays and lookup
```

- `--relay` (repeatable) is a relay server's URL. Agents fall back to it when a direct
  connection fails. With no relay, peers connect directly only.
- `--lookup` is the lookup service's pkarr URL. Agents publish their addresses there (direct
  addresses too, since the server is yours) and look peers up by endpoint id.
- `--lookup-domain` is the lookup service's DNS domain. Peers are also looked up with DNS
  queries for `_iroh.<id>.<domain>`. With no lookup at all, peers are reached at the
  addresses in their tickets.
- Once a profile names any of them, its agents use only those: no n0 relay, lookup server
  or DNS name (`*.iroh.link`, `*.n0.computer`) is contacted. Without them, internet mode
  works as before.
- They apply in internet mode. `--network local` stays direct-only.
- A digital worker without its own uses its owner's. Restart the agent to apply a change.
- `proofkin join` uses the joining profile's settings, so run `proofkin network set` for it
  first. So do `proofkin peers rotate-key` and `peers revoke`; `peers revoke-key` uses those
  of the profile its `--profile` names. `proofkin doctor --profile P` prints the
  `network services` line and checks that the profile's relay is reachable.

The test `lib::network::an_agent_with_self_hosted_relays_and_lookup_uses_them_and_never_n0s`
gives an agent a fake relay, a fake lookup service and a DNS resolver that records every
name. It dials a peer by endpoint id only, and checks that the relay and lookup were asked
and that no n0 name was looked up.
`lib::network::without_self_hosted_services_an_agent_looks_up_n0s_relays_and_lookup` checks
that a profile without them still uses n0's services.
`lib::network::self_hosted_services_must_be_web_urls_and_a_dns_domain` checks that a relay
or lookup that isn't an http(s) URL, or a domain that isn't a DNS name, is refused (claim
NET-10).

**GitHub policies.** With `--profile`, `proofkin doctor` asks GitHub about each linked
repository with the profile's account. Each result says in words what it found and what to
do:

| GitHub's answer | What doctor says to do |
| --- | --- |
| The account can push | Nothing (`OK`) |
| SAML single sign-on: the token isn't authorized for the organization | Open GitHub's authorization link (from its `X-GitHub-SSO` answer), signed in as the account, and authorize the token |
| IP allow list: this machine's address isn't on it | Run the agent on a network it allows (e.g. over the VPN), or ask an owner to add the address |
| Conditional access: the identity provider refuses this address | Run the agent on a network the policy allows, or ask your identity administrators |
| Enterprise boundary: an Enterprise Managed User (login `handle_shortcode`) and a repository outside its enterprise (a public one) | Link a repository inside the enterprise, or sign the profile in with an account that may contribute there |
| Read access only, no access (404), or a token GitHub refuses (401) | Ask for write access, check the linked name, or sign in again |

```text
  MISS github shop (SAML single sign-on) GitHub refused: the acme organization requires SAML single sign-on, and this account's token isn't authorized for it. Open https://github.com/orgs/acme/sso?authorization_request=… signed in as the account, authorize the token, then try again
```

- **Peers.** A serving agent asks GitHub the same about its shared folders' linked
  repositories, at start and every hour, and tells its peers. The boss's **Peers** list
  shows a warning chip for each refused folder in those words. A check that failed for a
  moment (GitHub, or the network to it: a TLS handshake timeout, a connection reset, no
  answer, HTTP 502, 503 or 504) is made again by itself, three minutes later or as soon as a
  peer connects, so its chip says when (*app: GitHub answered: … TLS handshake timeout;
  checking again at 9:30 PM*) instead of asking for `proofkin doctor`, which a refusal for
  signing in, a permission or a policy still asks for.
- **Pushes, pull requests and merges.** When GitHub refuses one for any of these policies,
  the error says the same words instead of GitHub's raw answer. A push isn't retried, since
  waiting doesn't help.

The tests:

- `lib::setup::doctor_says_sso_ip_allow_list_and_enterprise_boundary_refusals_of_linked_repositories`
  and `lib::github_policy::repository_checks_say_sso_ip_allow_list_and_enterprise_boundary_refusals_in_words`
  check doctor's words with fake GitHub answers.
- `github::a_push_refused_for_sso_ip_allow_list_or_enterprise_boundary_says_what_to_do`
  checks a push GitHub refuses.
- `lib::github_policy::git_graphql_and_merge_refusals_are_said_in_words` checks merges and
  API answers.
- `ui::a_peer_whose_repository_github_refuses_shows_what_to_do_in_a_warning_chip` checks
  the Peers list, and
  `ui::a_peers_github_check_that_failed_for_a_moment_says_when_its_agent_checks_again` its
  chips for a check that failed for a moment.

The enterprise-boundary and conditional-access refusals are recognized by their wording
("Enterprise Managed User", "outside … enterprise", "conditional access"). GitHub doesn't
document an exact text for them.

### Proven GitHub accounts

A peer's name is your alias for its key, and a GitHub login typed for it is only what its
owner says. So peers **prove** which GitHub account (host and login) their owner signs in
with, and only proven accounts are used.

```powershell
proofkin github signing-key --add --profile alice   # once: register alice's agent's signing key
proofkin peers mine --add octocat --add mycorp.ghe.com/octocat_corp --profile alice
proofkin peers verify bob --profile alice           # check bob's account now
```

- **How.** When two agents connect, each sends the other a challenge. The other signs a text
  naming both endpoint IDs, the challenge's nonce, the time and its account, with an SSH
  signing key its owner registered to the account (`proofkin github signing-key`, kept in
  the profile's secret store). The agent that asked fetches the account's signing keys from
  GitHub (`GET /users/{login}/ssh_signing_keys`) and checks the signature, and asks GitHub
  whether it still finds the account and whether it is suspended. No token is sent: each
  agent asks GitHub with its own sign-in. The proof holds only for that pair of endpoint
  IDs and for 5 minutes, so it can't be replayed to a third agent or kept for later.
  Enterprise Managed Users, who can't create public content, can register signing keys.
- **Shown apart.** `peers list`, the web UI's **Allowlist** and `/api/state` (`proven`:
  host, login and `proven_ms`) show the proven account apart from the typed one. A typed
  login that disagrees is flagged (`github_flagged`) and not used.
- **Only proven accounts are used.** Pull request steps ask a peer to review, for its
  sign-offs or `reviewers=`, only with the account it proved (at your own account's host
  when you're signed in to GitHub); the plan check says who hasn't proven one. A peer that
  reviews or approves pull requests for you
  ([peers that review](#pull-request-steps-opening-the-pull-request-from-the-plan)) does so
  only as the account it proved at the repository's host: an offer made as another login
  isn't used, nor shown on its card.
- **Your own accounts.** A peer that proves the GitHub account your profile signs in with, or
  one `proofkin peers mine` lists as yours, is [your own](#your-own-peers) unless you marked
  it as another person's (`owners_own` in `/api/state`, **yours** on the allowlist).
- **Checked again.** A peer proves its account again on every reconnect and every day while
  connected; for a peer that isn't connected, GitHub is asked every day whether it still
  finds the account. When GitHub no longer finds the account, reports it suspended, or the
  proof fails (or a peer that proved an account sends none), the peer is **paused until it
  proves its account again**: it gets no tasks, shared folders, Microsoft 365 content,
  factory agents, reviews, approvals, control or upgrades, though it can still connect and
  chat. The reason goes to the feed and the audit log. Its grants are kept: **Change…** and
  `peers allow` still edit them, and it gets them back when it proves its account again
  (`peers resume` can't end this pause). A peer whose owner set up no signing key proves no
  account, and nothing changes for it; nor does it when GitHub can't be reached.

The claim `PEER-ACCOUNT-PROOF-1204` in
[evidence/claims/1204-peer-accounts.json](evidence/claims/1204-peer-accounts.json) names the
tests: `lib::account_proof::a_proof_for_the_pair_is_accepted`,
`lib::account_proof::a_proof_for_another_endpoint_an_expired_one_or_one_not_made_by_the_account_is_refused`,
`lib::account_proof::an_account_github_no_longer_finds_or_reports_suspended_is_refused`,
`lib::account_proof::signatures_are_ssh_signatures_as_ssh_keygen_makes_them`,
`lib::plan::pull_requests::a_typed_github_that_disagrees_with_the_proof_is_flagged_and_not_asked_to_review`,
`lib::trust::a_peer_proven_as_one_of_the_owners_accounts_counts_as_the_owners_own`,
`lib::trust::a_peer_reviews_and_approves_only_as_the_account_it_proved`,
`lib::trust::a_held_peer_has_no_grants_until_released_and_keeps_its_owners_edits_meanwhile`,
`lib::trust::github_accounts_parse_only_plain_hosts_and_logins`,
`lib::agent::peer_accounts::a_suspended_or_missing_account_pauses_the_peer_and_stops_its_shares`,
`lib::agent::peer_accounts::a_peer_that_no_longer_proves_the_account_it_proved_is_paused`.

### Add a worker on another machine

On the boss, start the agent and run:

```powershell
proofkin invite laptop --profile boss --share shop=acme/shop --check 'test=npm test' --expires 24h
```

Send the printed `proofkin join` command privately to the new machine. Each `--share` names
an empty folder to create there, or a repository to clone if you give `=OWNER/REPO`.
Each `--check NAME=COMMAND` is for all invited folders. `--model` and `--effort` set the
worker's defaults. Without a name, Proofkin generates one. Invites normally last 24 hours;
the limit is 7 days. For a boss using `--network local`, issue the invite after the boss
starts so it has its address.

If the checks use Rust, install rustup and prepare the toolchain before joining:

```powershell
rustup toolchain install stable --profile minimal -c clippy -c rustfmt --no-self-update
```

For other stacks, install what the checks run: Node.js and the package manager, Python, Go,
the .NET SDK or a JDK. After joining, `proofkin doctor --profile <name>` names each one that is
missing or older than the repository asks for, and how to get it
([Other stacks' tools](#other-stacks-tools)).

On the worker, install Git and sign a fresh profile in to a provider. For repositories,
install the GitHub CLI and sign in. For example, to use Copilot:

```powershell
gh auth login
proofkin auth login copilot --profile laptop --gh-user YOUR-LOGIN
proofkin join <CODE>
```

The invite's name is the default profile; pass `--profile NAME` to use a different local
profile. Sign in that profile first. Join uses the first provider signed in on it (Copilot,
Claude, then Codex). For repositories it uses the profile's GitHub account if set, or the
active GitHub CLI account on github.com. The worker uses its own accounts, not the boss's.

Join shows the boss's name and endpoint id, folders, and check commands, then asks before
setting up anything. Continue only if you trust the boss and the commands. After you agree,
join runs `--version` on the first word of each check command and shows the version beside
the command. Each probe has 10 seconds. An unclear program, such as a quoted command or
a shell builtin, is shown as *not checked* and doesn't stop join. For `cargo <subcommand>`,
join also runs `cargo <subcommand> --version` and tells you how to add missing `clippy` or
`rustfmt` components. `--yes` skips the prompt, not the review or prerequisite checks.

If a check program can't run `--version` successfully within 10 seconds, join lists it with
the checks that need it. If a required tool or sign-in is missing, no worker setup is saved.
Repositories are linked like `proofkin repo link`, with a worktree per editing task and pull
request steps enabled. Each invited folder gets the listed checks and allows one editing task
at a time.

The boss admits the worker for chat only. Once the boss accepts, the worker allows the
boss to delegate tasks with full access in the invited folders only. Join prints the start
command, or starts the worker in the terminal if you pass `--start`. If the boss refuses or
can't be reached after preparation, the local setup can remain, but the boss gets no access.
If join fails or is interrupted while setting up a folder, run the same `proofkin join`
command again after fixing any problem. Join clears what it made for the unfinished folder,
keeps the prepared folders, and finishes the rest. If the boss didn't answer, retry once the
boss is online.
On retry, join fast-forwards the prepared clones when it can, as before a task.
The profile must still have no peers and only those folders, at their original paths. A different
invite can't reuse that setup.

In the boss's web UI, use **Allowlist → Invite a machine…** to create an invite, copy
its one-time join command, or revoke an open invite under **Open invites**.
The boss's activity feed reports the join or refusal. Run `proofkin invite --list --profile boss`
to see status, or `proofkin invite --revoke laptop --profile boss` to cancel an unused invite.
Revoking a used invite doesn't change either allowlist. To stop the boss from delegating
work, remove the boss from the worker's allowlist.

### Your own peers

One rule says whether a peer is **your own** or another person's (#1325). Linked
repositories' folders, MCP servers, Microsoft 365 content, automatic approvals, the plans
your model writes, whose plans' priority jumps your agent's queue ([plan
priority](#plan-priority)) and the [sharing scopes](docs/knowledge-sharing.md) of your
knowledge all follow it. A peer is your own when:

- it is one of your digital workers, or, on a digital worker, the agent it works for;
- you marked it as yours: `proofkin peers own <peer> on --profile P`, `peers allow ... --own`,
  or ticking **This is one of my own machines or agents** in its **Change…**. `proofkin join`
  marks the boss a machine invite set the profile up for;
- it [proved](#proven-github-accounts) one of your GitHub accounts (the one your profile signs
  in to GitHub with, or one `proofkin peers mine` lists), unless it is paused until it proves
  its account again.

A peer you mark as [another person's](#another-persons-peers) never is, whatever it proved.
A GitHub login typed for a peer (`peers github`, `--github`) makes no peer yours: it is only
shown, and flagged when it disagrees with the proof. Every other peer is another person's.

**After the upgrade.** Before #1325, a peer whose typed login was yours counted as your own for
MCP servers, Microsoft 365 and approvals, and v0.55.1's `proofkin join` kept its boss in a list
of its own. Once, when the agent starts, each peer typed with your login, and the boss in that
list, is marked as your own, unless you marked it as another person's, so nothing that worked
stops. The feed names them: `A GitHub login typed for a peer no longer makes it your own: ...
are now marked as your own: desk. If one is another person's, take that back: proofkin peers
own NAME off --profile P`. A login typed later marks no peer.

`lib::repo_access::one_rule_says_whether_a_peer_is_the_owners_own_for_folders_mcp_m365_and_approvals`
checks that a peer that proved your account is your own for all four, and that a peer with
only your login typed, or one marked as another person's, isn't.
`lib::trust::the_one_time_migration_marks_typed_owner_logins_and_joined_bosses_as_own_and_names_them`
and `lib::trust::the_profiles_own_marks_migration_runs_once_and_returns_the_feed_item` check
the migration (claim OWN-PEERS-1325).
`lib::trust::a_peer_that_proved_the_profiles_own_account_is_the_owners_own` checks that a peer
that proved the account your profile signs in with is your own with no account listed by
`peers mine`, but not while it is paused until it proves it again (claim
OWN-PEERS-PROVEN-ACCOUNT-1325).

### Another person's peers

Mark a peer that is another person's machine, not one of yours, with `--other-person`
(`proofkin peers allow <ticket> --profile P --delegate --other-person`), or tick **This is
another person's machine** when you add or change it in the web UI's Allowlist. A new entry
for another person's peer starts with least privilege. Your own peers keep the defaults
they always had:

| | Your own peer | Another person's peer |
| --- | --- | --- |
| Access of its tasks (`--access`) | `read-only` | `workspace-write`: may edit files, not run shell commands |
| Tasks an hour (`--tasks-per-hour`) | 20 | 5 |
| Upgrades (`peers upgrades`) | off | off |
| Availability and limits (`peers control`) | off | off |
| This machine's readings (`peers machine-readings`) | sent | not sent: only free task slots and whether there's room |

Change any of them as for other peers. `full` access lets a peer's tasks run shell commands
on your machine (in [the shell sandbox](#the-shell-sandbox-full), with no network), so for
another person's peer it needs an explicit choice: `--access full --allow-shell`, or ticking
**Let another person's tasks run shell commands on this machine** in the dialog. Without it,
`peers allow` and the web UI refuse and change nothing. Allowing the peer again keeps its
mark; `--no-other-person`, or unticking the box, makes it one of yours. `peers list` and the
Allowlist show **another person's** on such a peer.

`lib::trust::a_new_entry_for_another_persons_peer_gets_least_privilege_defaults` checks both
columns' defaults, and
`ui::another_persons_peer_gets_least_privilege_and_full_access_only_by_explicit_choice` that
the web UI refuses full access for another person's peer without the choice (claim
SEC-PEERS-1).

**Machine readings by choice.** An agent sends its [machine's readings](#machine-telemetry)
to your own peers: processor use, memory, disks and the work running there, with their last
hour. Processor use over time can show when someone is at the machine, so another person's
peer gets only what scheduling needs: this agent's free task slots and whether there's room
for a task now. Room means a slot is free past the tasks waiting, and by its last reading the
machine is neither short of memory or disk nor at its task budget. Its boss places work by
that room. On the boss, the peer's card under **Connected peers** says whether it has room
now, and the machines' notes, like `proofkin machines`, say *machine readings not shared with
this agent: it sends only its free slots and whether it has room*. To share them with one
such peer, tick **Share this machine's readings with it** when you add or change it in the
Allowlist (it applies at once). Or run
`proofkin peers machine-readings carol on --profile P`, which a running agent uses after it
restarts; `off` stops. `peers list` says *gets this machine's readings* on such a peer, and
the Allowlist shows **gets machine readings**. Allowing the peer again, or a key rotation,
keeps the choice; removing the peer forgets it. Your machine limits go with the readings:
another person's boss that may change them (`peers control`) shows them, and the ranges you
allow, in **Machine limits…** only once you share the readings with it.

`agents::another_persons_boss_gets_slots_and_room_but_no_machine_history_unless_opted_in`
connects a worker to another person's boss. The boss gets slots and room but no machine or
history, and `proofkin machines` says why, until the worker's owner opts it in; then it gets
both. `lib::agent::slots::a_load_without_the_machine_says_its_slots_and_whether_there_is_room`,
`lib::capacity::a_peer_withholding_its_machine_has_room_by_what_it_says` and
`lib::plan::forecast::a_member_withholding_its_machine_readings_is_placed_by_its_room` check what such a
peer sends and how the boss places work by it.
`lib::trust::machine_readings_go_to_own_peers_and_to_another_persons_only_once_opted_in` and
`lib::trust::a_rotated_key_keeps_the_machine_readings_choice` check the default and that the
choice is kept (claim MACHINE-READINGS-1).

### Unusual delegation

A running agent watches what each peer delegates to it, and warns you when that is well above
the peer's usual, before the peer's `--tasks-per-hour` stops it. The feed says **Unusual
delegation: ...** and the web UI's **Health** panel lists the warning for a day when:

- the peer's tasks in the last hour pass the most it delegated in any earlier hour of the
  last week and reach twice that (at least 10), or the last task its hourly limit allows if
  that comes first; at most once an hour per peer. A peer with a limit of 3 an hour and no
  earlier tasks is warned about with its 3rd task, before its 4th is refused.
- a task uses more access than every earlier task of the peer (at least 3) used, such as
  `full` after `read-only` tasks.

An agent learns each peer's usual in memory: after a restart it learns it again.
`lib::unusual::unusual_delegation_is_warned_about_before_the_limit` and
`agents::unusual_delegation_warns_the_owner_before_the_hourly_limit` check that the warning
comes before the hourly limit refuses the peer (claim SEC-UNUSUAL-1).

### Rotating and revoking keys

A profile's key reaches every peer that allowlists it, within each grant. Three commands
limit what a stolen or misused key can do:

- **Rotate:** `proofkin peers rotate-key --profile boss [--grace 24h]` makes a new identity
  key, and the old key signs a successor statement that names it. Proofkin sends the
  statement to each allowlisted peer at once, and the agent shows it to each peer it dials
  until that peer has answered once since the agent started, so peers that were offline get
  it later. A peer that trusts the old key moves its entry to the new key, with its name,
  grants, shared folders, Microsoft 365 grant, GitHub account, control grant, recovery key
  and whether it is another person's peer, and its feed says so. The GitHub account the old
  key [proved](#proven-github-accounts) goes with it, and so does a pause until it proves its
  account again. The old key keeps working there as the new one until the grace period ends
  (default 24 hours, from `0s` to `30d`); then the peer closes the old key's connections and
  refuses it from then on. A statement the old key didn't sign moves nothing, and nor does one
  for a key the peer never allowlisted; a peer that already allowlisted the new key keeps that
  entry. Restart the agent to connect with the new key (`peers id` shows it). A profile whose
  key comes from `PROOFKIN_IDENTITY_FILE` changes it in that file instead.
- **Revoke with a recovery key:** when you set up a profile, run
  `proofkin peers recovery-key --out boss-recovery.key --profile boss` and move the file,
  readable only by you, to offline storage. A profile makes one recovery key. Once its agent
  (re)starts, its hello tells each peer the recovery key's public half; a peer keeps the
  first one it hears for that key, and moves it with the key on a rotation. If you lose the
  machine, run `proofkin peers revoke-key --recovery-key boss-recovery.key <ticket-or-id>...`
  from any machine that has the file (add `--profile P` to reach the peers through P's own
  relays and lookup, as below). Each named peer that receives the revocation drops
  every key that recovery key recovers, with the old keys that still worked as them, ignores
  them from then on, and says so in its feed. A revocation the recovery key didn't sign is
  refused. Run the command again for peers it couldn't reach.
- **Drop one peer:** `proofkin peers revoke <name> --profile P` takes a peer off P's allowlist
  at once, ignores its key and closes its connections, then tells it, so its owner's feed
  says P dropped it. `peers allow` takes it back.

Successor statements and revocations travel on their own protocol, which any key may use, at
most 10 requests a minute per key: only their signatures decide what they change. `rotate-key`
and `revoke` reach peers through the profile's own relays and lookup when it has them
([Enterprise networks](#enterprise-networks-and-github-policies)), and `revoke-key` through
those of the profile `--profile` names; without them, through n0's public ones.

`lib::trust::rotation_moves_trust_and_grants_to_the_new_key`,
`lib::trust::the_old_key_is_refused_after_the_grace_period` and
`lib::trust::a_successor_statement_not_signed_by_the_old_key_is_refused` check the allowlist;
`agents::a_successor_statement_moves_a_peers_trust_and_grants_to_the_new_key` and
`agents::the_old_keys_connection_closes_when_its_grace_period_ends` check a running peer
(claim SEC-KEYS-1).
`agents::a_revocation_signed_with_the_recovery_key_drops_the_key_on_the_peers_that_receive_it`
and `agents::revoking_a_peer_drops_it_at_once_and_tells_it` check both revocations (claim
SEC-KEYS-2).

## Verify the setup

```powershell
rustc --version          # 1.94 or newer
rustup show              # active toolchain, e.g. stable-x86_64-pc-windows-gnu
cargo clippy --version
dlltool --version        # Windows Option A only
node --version           # v18 or newer
copilot --version
cargo build              # first build downloads crates (several minutes)
cargo test
```

## Run

Two agents, one of which serves Copilot and Claude to its peers. Sign its profile in and
allowlist the two profiles to each other first (see [Accounts and profiles](#accounts-and-profiles)
and [Internet P2P](#internet-p2p)):

```powershell
cargo run -- auth login copilot --profile worker --gh-user <login>
cargo run -- auth login claude --profile worker
cargo run -- peers id --profile boss                              # copy boss's ticket
cargo run -- share add myrepo D:\src\myrepo --access full --profile worker
cargo run -- peers allow <boss-ticket> --profile worker --delegate --access full --share data,myrepo
cargo run -- peers id --profile worker                            # copy worker's ticket
cargo run -- peers allow <worker-ticket> --profile boss

# terminal 1 (any machine): worker that runs tasks for boss; boss may edit files and run builds/tests in D:\src\myrepo
cargo run -- --name worker --providers copilot,claude --serve

# terminal 2 (any machine): a peer that delegates work to it (needs no LLM accounts)
cargo run -- --name boss
```

In terminal 2, once `+ worker` appears:

```text
/peers
  worker (ee5c95828c) serves [Copilot, Claude]
/delegate copilot Add unit tests for the parser module and make sure they pass
/delegate claude@worker Review src/lib.rs for bugs
```

### Commands

| Command | Description |
| --- | --- |
| `<text>` | Broadcast a chat message |
| `/ask-standin <question>` | Ask your peers' [stand-ins](#stand-in) a question in chat; each peer whose chat allowlist has you answers back to you only (see **Peers and agents ask the stand-in**) |
| `/ask <provider> [--model <name>] [--effort <level>] [--context max\|default] <prompt>` | Run a task locally (needs `--providers`), on that model, [reasoning effort](#models) and [context window](#models) if given |
| `/delegate <provider>[@peer[:folder]] [--model <name>] [--effort <level>] [--context max\|default] <prompt>` | Run a task on a peer that serves `<provider>` (first match, or the named peer), in a folder it shares with you (default: its `data` folder); `--model` picks one of the [models](#models) the peer allows (default: its default), `--effort` a reasoning effort it allows, and `--context` a context window (`max`, the default unless the peer's owner says otherwise: the largest the model offers on its provider; `default`: the provider's normal one; a window the peer doesn't allow runs on the largest it allows, and the result says so). `@#squad` gives it to the squad's least busy member that can run it, as a plan step on `#squad` would, and moves it to another member if that one turns it down. `@#any` does the same over every peer on your allowlist, with no squad to create: `/delegate copilot@#any:repo fix the build` goes to the least busy connected peer that shares `repo` and runs Copilot |
| `/plan <file>` | Run a [plan](#squads-and-plans): steps on peers (`@name`) or squads (`#squad`, or the built-in `#any`), in dependency order |
| `proofkin plans retro off --profile P` | Stop writing [planning lessons](#plans-learn-from-their-runs) for this profile; use `on` to turn them back on |
| `proofkin plans delegate on\|off --profile P` | Let the boss's model answer your own plan sign-offs, or keep them for yourself (the default) |
| `proofkin plans checks local\|ci\|auto --profile P` | Where steps whose work goes to a pull request step run the checks their folder's pull request CI also runs: on the worker (the default), [left to that CI](#pull-request-steps-opening-the-pull-request-from-the-plan), or whichever finished them faster |
| `proofkin plans auto-resume off --profile P` | Stop [automatic resumes](#what-the-boss-does-by-itself) for this profile; use `on` to turn them back on |
| `proofkin plans model-refusal <minutes> --profile P` | For how long placement skips a peer for a model its provider refused when a step's session started there (30 minutes by default; [more](docs/troubleshooting.md#a-peer-whose-provider-refuses-the-model)) |
| `proofkin plans fix-main-first off --profile P` | Stop the boss taking `P0` issues, triaging them and starting their plans ([Fix main first](docs/fix-main-first.md), on by default); use `on` to turn it back on |
| `proofkin plans merge-queue strict\|off [--batch N] --profile P` | With automatic merges on, merge ready pull requests in turn per repository, each tested on the latest main, up to `N` (4) tested together in one CI run on a `proofkin/queue/<n>` branch, `--batch 1` one at a time ([the merge queue](#the-merge-queue), the default), or as soon as each one's CI passed (`off`) |
| `proofkin plans merge freeze\|thaw --profile P` | [Hold every merge](#what-the-boss-does-by-itself) of the profile's plans until thawed; thawing keeps pull requests held one by one held |
| `proofkin pr hold\|release <number\|url> --profile P` | Hold a running pull request step's merge (it stays ready; the boss doesn't merge it), or release the hold; needs the profile's web UI running |
| `proofkin plans cancel-ci-on-conflict on\|off --profile P` | Cancel a plan pull request's queued and running CI while it [conflicts with its base](#pull-request-steps-opening-the-pull-request-from-the-plan) (`on`, the default), or leave it running (`off`) |
| `proofkin plans keep-awake plugged-in --profile P` | [Keep the machine awake](#keeping-the-machine-awake) during work only when plugged in (the default); use `always` or `off` to change this |
| `proofkin plan pause\|resume <plan> [--step S] --profile P` | [Pause or resume](#plan-pause) a plan running in the profile's web UI, or one of its steps |
| `proofkin checks run <peer>:<folder> <check>… [--branch B] --profile P` | [Run a folder's checks now](#running-checks-on-demand) on its peer, on its default branch or a pull request's branch; the output shows as it comes and the result is kept as an evidence run. Exits 1 if a check fails |
| `proofkin plan move <plan> <step> @peer\|#squad --profile P` | [Move a step that hasn't started](#plan-move) of a plan running in the profile's web UI to another peer or squad |
| `proofkin project create <name> --repo OWNER/REPO --repo OWNER/REPO… [--order OWNER/REPO,…] [--tracker OWNER/REPO] --profile P` | Link an app's repositories in a [project](#projects-an-app-of-several-repositories), in the order their changes land; a plan with `project: <name>` is tracked in its tracker and its pull requests merge in that order. `proofkin project list` lists them, `proofkin project remove <name>` removes one |
| `proofkin machine work off\|on --profile P` | [Keep work off this machine](#work-off): no squad, `#any` or fallback step goes to an agent on the boss's machine (`on`, the default, lets it while no other member can run it or start it now, and a step that checks another's work while only the member that did that work can) |
| `proofkin machines --profile P` | The connected peers' machines from the running agent: what each has now, its [last hour](#machine-telemetry) of CPU, memory and disk as charts, its work, what each check typically costs there, and peers on older releases with the release to upgrade to |
| `proofkin kb remove plan-lessons --lesson ID --profile P` | Delete one planning lesson, keeping the others; omit `--lesson` to delete the topic |
| `proofkin kb lesson list --profile P` | List the [planning lessons](#plans-learn-from-their-runs) with their ids, how often later runs confirmed and contradicted each, your marks, and whether the drafter reads it |
| `proofkin kb lesson add <words> --profile P` | Add a planning lesson in your own words (one line, at most 300 characters) |
| `proofkin kb lesson useful\|not-useful\|unmark ID --profile P` | Mark a planning lesson useful (read even when contradicted) or not useful (no longer read), or take that back |
| `proofkin kb lesson pin\|unpin ID --profile P` | Pin a planning lesson (always read, first), or unpin it |
| `proofkin repo lessons [on\|off] --repo R --profile P` | Turn [development lessons](docs/skills.md#development-lessons) on (the default) or off for linked repository `R` (its folder name or `owner/name`); without `on` or `off`, show whether they are on and its lessons, with their evidence and state |
| `/squads` | List your squads (the built-in `#any`, every peer on your allowlist, first) and which members are online |
| `/runs` | List saved evidence runs ([EDD with agents](#evidence-driven-development-with-agents)) |
| `/approvals` | Show approval requests waiting for you |
| `/approve <n> [note]`, `/reject <n> <why>`, `/changes <n> <what>` | Answer approval request `n` (signed with your key); `/changes` asks for changes, where the request offers it |
| `/tasks` | List your running tasks with their numbers |
| `/cancel <n>` | Cancel your running task `n`; the peer stops the model run and frees the slot |
| `/peers` | List connected peers, their Proofkin versions and providers, and who paused them |
| `/pause`, `/resume` | Stop accepting new work from peers, or start accepting it again |
| `proofkin pause --profile P`, `proofkin resume --profile P` | Save the same setting from another terminal or while the agent is stopped |
| `/ticket` | Print this agent's ticket (endpoint id + current addresses) |
| `/help`, `/quit` | Help, exit |

A paused agent finishes the tasks it has (including queued tasks), team runs it leads,
and the pull requests it is following, including their maintenance. It still accepts
sign-offs, messages for its owner and upgrade requests, and reports its status. New
tasks and model-backed chat questions from peers are refused. The pause survives restart;
`proofkin audit --profile P` records each pause and resume. Use the same **Pause** and
**Resume** buttons under **Work from peers** in the agent's web UI.

A control grant is one way: for a boss to control a remote `worker`, run
`proofkin peers control boss on --profile worker` on the worker. **Pause** then pauses
the worker for every requester, not just for the boss. **Offline** first pauses it and
waits for accepted work to finish, for up to six hours. If it is still busy then, it
stays paused. With `--now`, it stops running work as on a restart and the boss's
[automatic resume](#what-the-boss-does-by-itself) can pick up the interrupted runs.

An offline remote peer is still running, on **standby**. It disconnects from peers that
can't control it and refuses new connections from them, as well as work and chat from
any peer. Standby survives a restart. A controller can choose **Online**, or the owner
can run `proofkin online --profile worker`. A controller can't override a state the owner
set; to let peers choose again after you bring it online, grant control again. This
doesn't start a remote agent whose process isn't running. The peer's audit log records
who asked and what happened; the boss sees the results in its feed.

Results print when they arrive, so you can keep typing while tasks run.

When a task may edit files (`workspace-write` or `full`), its result ends with the files it
changed in the worker's workspace, so you can see what a delegated coding task touched:

```text
=== copilot on worker2 ===
DONE
---
**Files changed in the workspace (1):**
- added `p2p_live.txt`
```

Build output and dependencies (`.git`, `target`, `node_modules`, ...) are not listed. If
two tasks edit the same workspace at once, each lists both tasks' changes.

### Audit log

An agent started with `--serve` records every task a peer asks it to run, accepted or
refused, in the profile's `audit.jsonl`: peer name and key, provider (or `team` for a
[team step](#team-steps-handing-work-down-a-level)), the access the task got, outcome
(`done`, `failed`, `cancelled`, `refused`), duration, any error, and what the task is part
of on the peer's side (a step of one of its runs, or one of its tasks). The prompt is **not**
stored, only its SHA-256 and length. The log also keeps what the work used, as its provider
reported it: tokens (input, the cached part, output), Copilot
premium requests, the Claude Agent SDK's cost estimate, and the context window the work ran
on (its size in tokens, and Copilot's tier, e.g. `1,000,000-token context window
(long_context)`). A provider that reports nothing
records nothing, not zero. The requester gets it with the result, and the web UI shows it
on the finished task.

The boss also records each delegated sign-off in `audit.jsonl`, with the provider, model,
decision, and note. If a blocked or unreadable reply leaves the sign-off for you, the log
records why instead. A review that leaves the sign-off for you rather than send the work back
(for what the workers can't produce, or for the same missing item again) is recorded as `left
for the owner`, with the model's note. Its review prompt is not stored. The web UI's audit log folds the note
under **What the model said**. An automatic merge of a plan's pull request is recorded as a
merge, not a task: the web UI's audit log and `proofkin audit` say what was merged, with
its run, head and GitHub account. When the [stand-in](#stand-in) decides a question from
Teams or a peer, the log notes only that it did, when, and the kind of decision (`skip`,
`take-message` or `answer`): who asked, what, and the reply stay in the stand-in's own log.
A task or turn sent with [images](#attachments-in-a-message) names each one in its entry
(`images`) by name, type, size and SHA-256, never its content, and `proofkin audit` prints
them under it (`images: screen.png (3145728 bytes, sha256 …)`).

```text
> proofkin audit --profile worker
time (UTC)           peer            task provider access           outcome   seconds  prompt
2026-11-15 18:39:55  boss               1 copilot  read-only        done          7.0  43 chars, sha256 7a9139bee1be
                used: 41,210 tokens in (36,864 cached), 512 tokens out, 1 premium request
2026-11-21 05:50:18  boss               1 team     workspace-write  done          7.0  66 chars, sha256 f9c32289c1a4
             part of: step build of run 20261121-055018-74874
usage by peer and provider, as providers reported it:
  boss           copilot      1 task   41,210 tokens in (36,864 cached), 512 tokens out, 1 premium request
```

`--limit N` shows more entries and `--json` prints the raw lines.

The boss also writes a line in the profile's `audit.jsonl` for each knowledge topic or skill of
yours that a plan step's prompt takes to a peer, once the step's task is sent (#1551): within
its [sharing scope](docs/knowledge-sharing.md), or approved beyond it. The line names the topic
or skill by name, size and SHA-256, never its text, with the peer and its key, the step and
run, its scope, and who approved it beyond its scope (`you`, or `boss (delegated)`) with the
scope an approval widened it to. Each one a sign-off shows a peer approver gets a line too.
`proofkin audit` and the web UI's audit log say it in words:

```text
2026-12-08 10:15:02  Shared topic glossary (812 characters, SHA-256 0a1b2c3d4e5f…, scope own) with bob for step build of run 20261208-101500-48213: approved by you
```

#### Sending the audit log to one place

Each agent keeps its audit log on its own machine. For incident response, it can also send
each record, as it's written, to one place: a file share, a syslog server, or an HTTPS
endpoint such as a log ingestion API.

```text
proofkin audit --export https://logs.example.com/ingest --header "Authorization=Bearer KEY" --profile worker
proofkin audit --export syslog://logs.example.com --profile worker
proofkin audit --export \\fileserver\audit\ --profile worker
proofkin audit --export off --profile worker
```

- **HTTPS**: each send is a POST of a JSON array of events, and any 2xx answer means the
  sink has them. `http://` works only to this machine (`127.0.0.1`, `[::1]` or `localhost`).
  The URL can't hold a user name or password: give the header the endpoint needs with
  `--header NAME=VALUE`. Its value is kept in the profile's secret store, and setting another
  sink deletes it. `proofkin audit` shows the URL without its query, which may hold a key,
  and errors never name the URL.
- **Syslog**: RFC 5424 messages over TCP (RFC 6587 octet counting) in the log audit facility
  (priority 110), with app name `proofkin`, message ID `audit` and the event as JSON. Port 514
  unless the URL names one.
- **A file or folder**, by its absolute path: a file gets one JSON line per event. A folder
  (one that exists, or a path ending in a separator) gets a file per agent, named by its key
  (`<key>.jsonl`), so many agents can share it. A write counts once the file is flushed to
  disk.

The owner's choice wins. Where the owner sets none, the enterprise default applies: set
`PROOFKIN_AUDIT_SINK` in the agents' environment to a sink in the same forms, and
`PROOFKIN_AUDIT_SINK_HEADER` to `NAME=VALUE` when an HTTPS sink needs a header.
`--export off` stops the owner's sink, and the enterprise default applies again.

Each event carries the record as `audit.jsonl` has it, the agent's proven account and the
requester's (#1204):

```json
{"seq": 18234,
 "agent": {"name": "worker", "key": "9f3c…", "github": {"login": "ada", "host": "github.com"}},
 "requester": {"name": "boss", "key": "5be1…", "github": {"login": "bob", "host": "github.com"}},
 "record": {"ts_ms": 1763318395000, "peer": "boss", "peer_id": "5be1…", "task_id": 7, "outcome": "done", …}}
```

- `agent`: the agent's profile name, its key (endpoint ID, which every connection to it
  proves) and the GitHub account the profile signed in with (a digital worker's owner's).
- `requester`: who asked for what the record records. For a peer, the key its connection
  proved, its name in the allowlist and the GitHub account it proved it signs in with, as
  your allowlist holds them when the event is sent. A GitHub account an allowlist entry only
  names (`peers github`) isn't proven, so it isn't sent: a peer that proved none has no
  `github`. An old key a [key rotation](#rotating-and-revoking-keys) replaced goes as its
  successor while it still works. A peer's GitHub account check (the account it proved, or
  its pause until it proves it again) goes with that peer. For what the owner did on this
  machine (a pause, a merge hold, their own limits, a merge the boss made for them, a share
  of their knowledge with a peer), the owner, with `"owner": true` and the profile's GitHub
  account. A stand-in decision has `null`: who asked stays in the stand-in's own log.
- `seq`: where the record starts in the agent's `audit.jsonl`. With the agent's key it names
  the record.

A sink gets the records written from when it's set; `proofkin audit --json` prints the
earlier ones. A running agent reads the setting before each send and sends each record as
it's written. When the sink fails, nothing is lost: the records wait in `audit.jsonl`, and
`audit-export.json` in the profile keeps how far the sink got. The agent tries again after 5
seconds, then twice as long each time up to 5 minutes, and then sends what waited, in order,
with what was written meanwhile. Its log notes the first failure of a run of them. A sink may
get a record twice (from a file share that failed partway through a write, say) but never
misses one: drop the copy by its `seq` and the agent's key. `proofkin audit` ends with how
the export is going:

```text
export: https://logs.example.com/ingest (set by its owner): all sent, the last at 2026-11-16 08:12:40 UTC
export: syslog://logs.example.com:514 (the enterprise default, PROOFKIN_AUDIT_SINK): 3 records wait in the audit log; the last try, at 2026-11-16 08:12:40 UTC, failed: …
```

`lib::audit_export::audit_records_reach_the_sink_with_the_agents_account_and_the_requesters`
sends a peer's tasks, the owner's merge hold and the peer's change to the limits to a folder
and to a syslog server, each once, with the agent's proven account and the requester's: the
account the peer proved, not the one its allowlist entry names.
`lib::audit_export::a_failing_sink_keeps_the_records_and_sends_them_once_it_works` has an
HTTP sink answer 503: the records wait in the log, and once it answers 200 they arrive, in
order, with the one written meanwhile.
`lib::audit_export::sinks_are_https_syslog_or_an_absolute_path` checks which sinks are taken
(claim AUDIT-EXPORT-1).
`lib::audit_export::a_peers_account_proof_and_pause_go_with_that_peer_as_the_requester` sends
a peer's proven account and its pause with that peer, paused, as the requester (claim
AUDIT-EXPORT-PEER-ACCOUNT-1).

#### Work IQ audit file and budgets

Every call to [Work IQ](docs/work-iq.md) (Microsoft 365 work context), whether it is done,
failed or refused, is one line in the profile's `workiq-audit.jsonl`: time, tool, purpose (a
step of a run with the run id, a knowledge import, a gateway task, `doctor`, a command, a
chat question (`chat-ask`), a chat answer's card (`chat-action`: the read of its item, or its
change), a sign-off's `notice`, with its run and step when it has them, or the `stand-in`),
audience (`local` or the peer's name), the query's SHA-256 and length (never its text; for a
change, its path's), outcome (`ok`, `refused`, or the error's class), the counts of results
and withheld results and the sensitivity labels seen when known, the request and correlation
ids, and the duration. An answer with a status of 400 or more is recorded with its error
class, even when Work IQ doesn't flag the call as an error, and still counts toward the
budgets. A reply with only `fetch` entries is logged without results or withheld counts.
A write error only warns.

Calls are limited to 200 a day (the local date) and 25 per run. A call over a budget is not
sent: it fails saying which budget is used up and how to raise it, and is recorded as
`refused` (refused calls don't count). Use comes from the log. The stand-in's calls (purpose
`stand-in`, like its reads of your automatic replies) have their own budget of 600 a day
instead, and `workiq usage` leaves them out.

```text
> proofkin workiq usage --profile alice
> proofkin workiq budget --per-day 500 --per-run 40 --profile alice
> proofkin workiq changes on --profile alice
> proofkin workiq changes on --wait 3m --profile alice
```

`budget` keeps a limit you leave out, and saves them in `profile.json` (`workiq_budget`).
`changes on|off` lets the profile's plans make the Microsoft 365 changes you sign off, a
digital worker's tasks for you make each change you sign off (in a folder whose `workiq`
server has `--changes`, see [Work IQ as a tool for tasks](#work-iq-as-a-tool-for-tasks-mcpworkiq)),
and a chat answer's cards make the change you press their button for (see
[Next steps from an answer](#next-steps-from-an-answer)),
or stops them (`workiq_changes`; off by default, see [Making Microsoft 365 changes in a
plan](#making-microsoft-365-changes-in-a-plan-workiq-apply)). `--wait` sets how long such a
task's change waits for your sign-off, in awake time: 1 to 10 minutes, as `5m` or `5`
(default 5; `workiq_changes.wait_minutes`).
`proofkin workiq agents --profile alice` lists the declarative agents Work IQ offers (name
and id), for `agent=` on [`@workiq` steps](#asking-microsoft-365-in-a-step-workiq).

#### Sign-off notices in Teams or mail

When a sign-off waits for you (a plan's `approve @me` step, or a change a digital worker's
task for you holds), Proofkin can tell you in Microsoft 365 as well, so you don't have to
watch the web UI. You still answer it in Proofkin: in the web UI, or with `/approve` in the
agent's terminal. Notices are off by default; you opt in once per profile:

```text
> proofkin workiq notices mail --profile alice
> proofkin workiq notices teams --list --profile alice
> proofkin workiq notices teams --chat 19:abc123@thread.v2 --profile alice
> proofkin workiq notices off --profile alice
```

- `mail` sends each notice to the signed-in account's own address (its UPN), with Work IQ's
  `do_action` on `/me/sendMail`; it isn't kept in Sent Items.
- `teams --chat <id>` posts it in a Teams chat you choose (`create_entity` on
  `/chats/{id}/messages`). Before keeping the chat, Proofkin checks you are a member of it
  (`fetch` on `/me/chats/{id}`). `teams --list` shows up to 20 of your recent chats (id, type
  and topic) to pick from, and changes nothing. Teams' chat with yourself (`48:notes`) isn't
  in the Microsoft Graph reference, so it isn't offered.
- The setting is `workiq_notices` in `profile.json`: `{"to": "mail"}` or `{"to": "teams",
  "chat": "<id>"}`. A digital worker that uses your Work IQ uses your setting and your
  account, so its notices come to you (you set them on your own profile).

A notice is plain text: `<agent> waits for your sign-off of "<title>" (run <run id>, step
<step>). Answer it in Proofkin's web UI or with /approve in the agent's terminal. This message
holds nothing of what you are asked to sign off.` A held change's notice names your task's
number instead of a run and step, and a mail's subject is `Proofkin: sign-off waiting:
<title>`. The title is cut to 200 characters, redacted and stripped of control characters. A
notice never holds the change's content, recipients or body, nor any step's result.

Each notice is a change Proofkin makes with your account, which you opted in to, so it needs
no sign-off of its own. It goes through the audit with purpose `notice` and counts against
the budgets. It is sent once, in the background, so the sign-off doesn't wait longer for it
(a held change's wait runs from when the call was held). A notice whose call Work IQ fails or
refuses is told in the activity and recorded in the audit. A notice that can't be sent at all
(no usable Work IQ account, an account address that isn't an email address, a chat id that
isn't one) makes no call, so it is told in the activity only. Either way, it isn't sent again
and the sign-off still waits. `workiq doctor` and the web UI's Work IQ card say where
notices go.

#### Checking the Work IQ connection

```text
> proofkin workiq doctor --profile alice [--json]
```

Checks the connection in order and stops at the first check that fails:

1. **discovery** (hosted accounts): Work IQ's `/.well-known/oauth-protected-resource/mcp`
   answers with `resource` and `authorization_servers`.
2. **sign-in**: the profile has a Work IQ account and, when hosted, its refresh token.
3. **token** (hosted accounts): a fresh access token for Work IQ (`aud`
   `api://workiq.svc.cloud.microsoft` or `fdcc1f02-fc51-4226-8753-f668596af7f7`) for the
   account's tenant (`tid`) with the `WorkIQAgent.Ask` scope. The token's claims are read
   only for this diagnosis, not trusted for anything else.
4. **tools**: `tools/list` works and offers `retrieve`.
5. **retrieve**: one small `retrieve` ("Proofkin connection check"). It is a real call, so it
   is in the audit file with the purpose `doctor` and counts against the budgets.

A failure says what is wrong, the fix and who makes it: the Work IQ service principal (a
tenant admin runs `az ad sp create --id fdcc1f02-fc51-4226-8753-f668596af7f7`), admin consent
(with the consent URL for the account's app and tenant), user assignment (an admin, under
Enterprise applications, Users and groups), billing and the spending policy (a billing admin,
in the Microsoft 365 admin center), the Work IQ MCP policy (an admin, Microsoft 365 admin
center, Agents, Tools, Work IQ MCP), or signing in again (you). The command exits with 1 when
a check fails. `--json` prints `{"profile", "ok", "checks": [{"name", "result", "detail",
"fix": {"who", "action"} | null}], "changes", "change_wait_minutes", "notices"}`, with
`result` one of `ok`, `failed` and `skipped`, for the web UI. After the checks, the report
says whether Microsoft 365 changes are on (and how long a task's change waits for its
sign-off) and where [sign-off notices](#sign-off-notices-in-teams-or-mail) go (`notices` in
the JSON: `{"to": "mail", "address"}`, `{"to": "teams", "chat"}`, or `null` when they are
off).
`proofkin doctor` also shows one Work IQ line per profile (signed in or not, and
the connection) without calling Work IQ.

### Cancelling tasks

`/cancel <n>` (or **Cancel** in the web UI) stops a task you started. For a delegated task
the peer is told to stop: it aborts the Copilot session (or the Claude/Codex run) and stops
any checks it was running. It cleans up [eligible leftover processes](#the-shell-sandbox-full)
before removing the worktree, frees the task slot, and records the task as `cancelled` in its
audit log. A dropped connection isn't a cancellation; see [Internet P2P](#internet-p2p) for
the task grace and stop messages.

### Squads and plans

A boss (a person, or itself a digital worker) groups peers into **squads** and runs
**plans**: steps that run on a named peer or on any member of a squad, in dependency
order, in parallel where possible.

```powershell
proofkin squad create qa --member alice,tester --profile boss
proofkin squad list --profile boss
proofkin squad remove qa --profile boss
```

A plan is a text file with one step per line (`//` starts a comment):

```text
// id [after a,b] @peer[:folder] | #squad[:folder] [using provider] prompt
api @alice:repo Summarize the public API of src/agent.rs
tests after api #qa:repo using claude Write test ideas for this API
docs after api #any:repo Update the API section of the README
report after api,tests @helper Write a one-paragraph status report
```

- `@peer` runs on that peer; `#squad` picks an online member that serves the provider and
  shares the folder. It compares **machines first**: tasks running across their peers,
  plus checks waiting for a shared check slot and your pending tasks sent to any peer on
  that machine. The pending tasks count as soon as they are sent, before another machine
  report arrives. Among equally loaded machines it compares the members' own tasks: what
  each peer runs or queues for others, plus your own tasks waiting on it. If a peer
  doesn't report its machine, its own task count stands in for machine load.
  `:folder` defaults to `data` and `using` to `copilot`.
  A member that runs no providers (an agent that only delegates) never gets a squad's
  steps, except team steps when a folder it shares has a team plan; sign-offs
  (`approve`) need a person (`@name` or `@me`), not a squad (`#any` included).
- A squad, including `#any`, skips peers paused by you or by their owners and says why.
  If nobody can take the step because of a pause, it waits. A step for a named `@peer`
  waits for that peer to resume rather than sending new work. You can cancel the waiting
  run or use **Resume…** to move an unfinished step where the plan permits, reusing finished
  steps. Automatic resumes also wait for paused peers. **Run task** and `/delegate` tell
  you why when the requested peer is paused.
- A squad, including `#any`, also skips a peer that can't run the step's model now: its
  provider refused the model when a step's session started there (Copilot's
  `Model "claude-opus-5.5" is not available`, or `400 The requested model is not supported`),
  in the last 30 minutes (`proofkin plans model-refusal <minutes> --profile boss` changes
  this), or its model list lacks the model or is empty (a peer whose list the boss never read
  isn't skipped). Such a refusal uses up no attempt and isn't the model's failure, even for a
  step with one attempt: the step moves at once to a member that can run the model, a step
  pinned with `or #squad` goes to its squad, and one pinned without waits for its peer, with
  the reason on its card, until the 30 minutes end. With no member that can run the model,
  the step waits. The step's progress names each peer skipped
  (`w1 skipped: Copilot refused claude-opus-5.5 at 09:05`), and while the refusal lasts its
  card adds the line when its progress doesn't say it already
  (`skipped w1: Copilot refused claude-opus-5.5 at 09:05`). The boss asks the peer to list its
  models again, and its **Peers** card warns of the refusal (the model, since when, the
  provider's words and what to check) until the peer runs that model again
  ([A peer whose provider refuses the model](docs/troubleshooting.md#a-peer-whose-provider-refuses-the-model)).
- Peers using the same Proofkin home share the check slots and a random machine ID kept
  in `machine-id` there; the ID is never a host name or address. The web UI's **Peers**
  list and `/peers` show which connected peers share a machine and its running tasks,
  checks using slots, and checks waiting for slots. When machine load changes which peer
  would have been picked by task count alone, the step's progress says why.
  The machine report also gives the machine's resources, as numbers only (never paths or
  host names): its logical processors and their use over the last minute, total and
  available memory, free and total space on the volume of the Proofkin home and on each
  other volume holding the agent's worktrees, how much its worktrees take with their
  build caches, and how much the model's session logs of its profile take (each measured at
  most every 10 minutes). The **Peers** list shows them short on
  the machine line, for example `8 processors, 35% busy · 6 GiB of 16 GiB memory available
  · 30 GiB of 100 GiB disk free` (the volume with the least free space), with every volume
  in its tooltip; `/peers` prints them on a `Resources:` line. An agent from before this
  report shows **resources not reported**. Under the machine line, a peer's **Details** show
  what its work keeps on disk and its last cleanup, as it last measured them, for example
  `Footprint: 35 GiB · 3 worktrees (2 GiB) · build caches (30 GiB) · 14 task branches · 40
  model session logs (3 GiB)` and `Last cleanup 10:15: removed 2 model session logs and 1
  task branch (1 GiB freed)` ([Housekeeping](docs/housekeeping.md#on-the-peers-list)).
- **Squads and `#any` place steps by machine headroom.** After the rules above (how busy,
  then check history), a squad or `#any` step prefers the member whose machine has clearly
  more room: the scarcest of its available memory, free disk and idle processors, as a share
  (machines within 10 points of each other count as equal, and older agents' as unknown),
  and its
  progress says so (*on worker: its machine has more room than w2's …*). It skips a member
  whose machine is under its memory or disk floor (see **Resource floors** above) while
  another member can run it, and says
  why: *on w1: belton-devbox2 skipped: 6 GiB free disk, under its 10 GiB floor*.
- **The boss's own machine comes last.** A squad or `#any` step keeps off the boss's own
  machine (the same machine ID), so that machine keeps its room for the boss, and with
  [work kept off it](#work-off) never goes there. Otherwise it goes to an agent there only
  when no member elsewhere can run it, or when none elsewhere can start it now (a free task
  slot, and its machine under its task budget) and one there can, its card saying why: *on
  w1 (the boss's machine): no member elsewhere has a free slot (w2 2 of 2, worker3's machine
  3 of 3)*. That agent must also have its machine above its floors, its folder free and the
  tools the step's checks need. When no member can start it now, it goes to a member
  elsewhere. A step that checks another step's work goes there rather than to the member
  that did that work (below).
- <a id="work-off"></a>**Keep work off this machine.** `proofkin machine work off --profile
  boss` (or **Keep work off this machine** in the web UI's **Settings**, under the agent's
  settings) makes it strict: no squad, `#any` or fallback step goes to an agent on the
  boss's own machine, even when no other member can run it. Such a step waits, and its
  progress says why: *waiting: work is kept off this machine (w1 is on it) and no member
  of #any elsewhere can run it; proofkin machine work on lets it run here*. A step that
  checks another step's work waits too, instead of going back to the member that did that
  work, when the only other members that can run it are on that machine; its card says
  whom it waits for (below). A step that names a peer on that machine (`@w1`) still runs
  there. `proofkin machine work on` (the default) lets work run there again, and waiting
  steps go on at once.
- **A step held back by its machine moves.** A squad or `#any` step that has waited 30
  minutes on its worker for memory, disk space, the processors or a free task slot on that
  machine moves to another member that can run it now, as a turned-down step moves (its
  card says **moved here**: *it waited 30 minutes for its machine: waiting for memory: …*).
  One waiting for a free task slot on that machine moves as soon as another member can start
  it now (below). If no other member can take it, it keeps waiting where it is. A step on a
  named `@peer` keeps waiting there, and its progress says why, unless it has a
  [fallback](#plan-move) or you move it.
- <a id="squad-folders"></a>**Squad steps start where their folder can start them now.**
  Each peer reports each folder's task limit (`share tasks`) and how many editing tasks it
  runs or queues; an older peer that reports neither counts as one task at a time per
  folder. A squad or `#any` step that edits a folder goes only to a member whose folder
  can start it now: a member whose folder runs as many tasks as it may is skipped while
  another's is free, and the card says why (*on w2: w1 skipped: plan 402's build is using
  its proofkin folder*). If no member's folder is free, the step waits at the boss, its
  card saying *waiting for a free proofkin folder on #devboxes (6 busy)*, and goes to the
  first member that frees up, in its turn ([plan priority](#plan-priority)).
- **A step sent to a member doesn't run until its model starts.** Until then its card and
  `progress` say what it waits for, not **Running**: *sent to worker3: waiting for it to
  start*, or, queued there for its folder, *waiting for worker3's proofkin folder: plan
  402's build is using it (next in line)*. Queued there behind other work (for a free slot,
  its machine's task budget or its folder), it moves as soon as another member can start it
  now, as a pull request step's round does (below). It goes to one of the members that can,
  picked as for any squad step (above), and its card says **moved here** and why (*moved
  here: worker3: waiting for a free slot on worker3 (next in line); on w1 (the boss's
  machine): no member elsewhere has a free slot (worker3 2 of 2 and 1 queued)*). While none
  can, it stays queued. A check never moves to the member that did the work it checks, and
  no step moves to a member whose tools fail its checks while its own member's pass them.
  It also moves when its member leaves the squad (*moved here: worker3: it left #devboxes*).
  A step whose model has started stays. Steps on a named `@peer`, pull request steps and
  **Move to…** keep working as before, though a pull request step moves for a round its
  peer can't start (below).
- **A pull request step moves for a round its peer can't start.** Once its pull request is
  open, a pull request step on a squad (`#any` included) runs its CI-fix, review and
  conflict rounds on the peer holding its branch. When that peer can't start one, because
  its task slots or its machine's task budget are full or its machine is under its memory
  or disk floor, the round queues there, and the step's card names it (*CI fix 1 of 3:
  waiting for a free slot on w1 (next in line)*). The boss then moves the step to another
  member of its squad that can take its pull request over and start the round now, chosen
  as for any squad step (above). That member follows the pull request as after
  [**Move to…**](#plan-move-running): the peer the step leaves drops the queued round, and
  the member takes the same pull request over and starts the round at once. The boss looks
  as soon as the round queues, and again while it waits. A move keeps the pull request, its
  review threads, its rounds count and its timeout, and the step stays on its squad, so a
  later round can move again. If you move it yourself (**Move to…**) before it gets there, it
  goes where you moved it. Its card, its result and the run's record say where it moved
  and why (*moved to w3: w1 had no free slot for its CI-fix round (2 of 2 in use)*). While
  no other member can start the round, it stays queued, and the step's card and, while the
  run goes on, `proofkin runs show` say where it waits and why no other member can take it:
  *its CI-fix round waits on w1: no other member of #devboxes can start it now: w2 is paused
  by its owner; w3 has no free slot (2 of 2 in use)*. A step pinned to a peer
  (`pr @peer:folder`) or moved to one never moves this way, nor does a round that waits for
  its folder or whose model has started, until the round ends: a try of it that its machine
  or GitHub's connection stopped waits to try again on the same peer, with the work it kept.
- **The plan check counts a machine's task budget.** When steps that can run at once all
  land on one machine's agents (named `@peer` steps, or squad steps whose only able members
  share a machine) and they outnumber its task budget (`PROOFKIN_MACHINE_TASKS` or
  `--machine-tasks`, else the sum of its agents' slots), it warns: *steps a, b, c can run at
  once on one machine (w1, w2), more than its task budget of 2: the others wait there for a
  free slot*. It's a warning: the plan runs, the extra steps wait.
- **The plan check counts the systems squads run.** Each peer's hello tells the operating
  system it runs on (`linux`, `windows` or `macos`; older peers tell none). The boss keeps the
  last one each allowlisted peer told in its allowlist, so it knows it while the peer is
  offline and after a restart, and forgets it when you remove the peer. A step whose text
  asks for runs on a system, as in *200-run loops on Linux and Windows* or *run the tests on
  macOS*, gets a warning when it is drafted, checked and started if no member of its squad
  (or the peer it names) runs it: *it asks for runs on Linux, and no member of #devboxes runs
  Linux: w1 and w2 run Windows*. A sign-off that asks for such runs is checked against the
  squads of the steps it runs after. Only a request to run there counts: a system named after
  "on" or "under" in a sentence that asks for runs, tests, loops or builds, not one in a
  sentence that says not to, in backticks, or merely mentioned. A member whose system isn't
  known yet might run it, so there is no warning until every member's is known. It's a
  warning: the plan runs.
- **`#any`** is a squad that is built in: every peer on your allowlist, so a plan needs no
  squad set up, and a peer you allow later is in it at once. A step on `#any:folder` (or
  `#any`, for the `data` folder) goes where a step on a squad of all of them would: the
  least busy connected peer that can run it in that folder (its provider, folder, checks,
  access and MCP servers). It moves to another peer as squad steps do, and `timeout=`,
  **Run it again** on another place and the card saying which peer took it work as for any
  squad. The plan check says when no peer can run it, and why. `proofkin squad list` shows
  it first: `#any (built in): every peer on your allowlist (N)`.
- The name `any` is reserved: `proofkin squad create any` and the web UI's **New squad**
  refuse it (*any is built in: every peer on your allowlist*). A squad named `any` in a
  `squads.json` from before keeps working as written; the plan check warns that it hides
  the built-in one, so remove it (`proofkin squad remove any`) to use `#any`.
- If a squad member turns a step down (it is over your hourly limit, or stopping) or goes
  away for good, the step moves to another member that can take it, and its task says
  **moved here** and why. A step on a named `@peer` fails instead. When a member went away
  on purpose and no other can take the step, it waits at the boss for one
  ([A gone peer's steps](#plan-gone-peer)).
- **A member that stops hands on its work.** If the model stops on its last attempt or
  a check times out or hits a known machine failure, a squad step (including `#any`)
  can go once to another member that can run it. The next member starts with the patch
  of any work the first kept, merged onto the current repository if it has moved on,
  and is told why the first member stopped. The card says **handed on** and why. The
  run's report lists that stop, but the step's evidence comes from the member that
  took over. If there is no eligible member, the worker didn't report a stop, the
  checks ran and found problems in the work, or the step is on a named `@peer` or has
  already been handed on, it fails instead.
- **A step that checks another step's work goes to another member.** A step with `apply=X`
  checks X's work if it has no `issue=` or names the same issue as X. If it names an issue
  X does not, it builds new work instead. There's no same-peer warning, and a squad picks
  as usual, so the peer that did X can continue the work.

  A check on a squad (`#any` included) goes to a member other than the peer that did X
  when another member can run it, even a busier one, so the check is independent. That
  comes before sparing the boss's own machine: the check goes first to such a member off
  that machine, and when the only such members are on it, to one of them rather than back
  to that peer, its card saying why (*on w1: worker skipped: it did impl, which this step
  checks*). With [work kept off that machine](#work-off) (`proofkin machine work off`), it
  never goes there: it waits at the boss for another member elsewhere, as a step waits for
  a [free folder](#squad-folders), its card saying whom it waits for (*waiting for a member
  other than worker, which did impl: work is kept off this machine (w1 is on it) and no
  other member of #dev elsewhere can run it; proofkin machine work on lets it run here*),
  and goes to the first that can take it. When it moves after a refusal, the next member
  isn't that peer either. When no member but that peer can run it at all, on the boss's
  machine or elsewhere, the check can't be independent: it runs on that peer, and its card
  and the run's record say so (*checked by the same peer that made the work (worker): no
  other member could run it*), as do the run's report (`runs show`) and, on a tracked run,
  its issue's comment. The plan check warns when a step checks its own work: when both
  steps name the same `@peer` (*step review checks the work of impl on the same peer
  (worker): name another peer, or use a squad*), or when only one member of the squad can
  run the step and it can make that work too (*… only worker in #dev can run it*). It's a
  warning, not an error: a plan may mean it.
- **Squads learn who finishes, with nothing to set up.** When a plan's squad step (`#any`
  included) has checks (`verify=`), the squad looks at the evidence runs you saved in the
  last 14 days (`runs\<id>\run.json`, failed steps included): for each member that can run
  the step, that member's runs of those checks in the step's folder. It picks:
  1. not a member whose most recent run of one of those checks **timed out** (it has no
     exit code: it ran past the runtime's 30-minute limit), while another member's didn't;
  2. the least busy of the rest, as above;
  3. of those equally busy, the one whose checks **typically take the least time**: the
     median, over its last 5 steps where those checks ran and passed, of the time they took
     in all. A member with no such run comes after those with one;
  4. then the first by name.

  A step without `verify=`, and a task you run on a squad on its own (**Run task**,
  `/delegate @#squad`), go by machine and peer load alone, then by name. When check
  history changes the pick, the step's progress also says why: *on worker:
  belton-devbox's last claims check timed out*, or *on worker: its claims checks take 4 min,
  worker3's 9 min*. A plan run reads the saved runs once, and again only when a step ends
  (then only the records that changed; one that doesn't parse is skipped); its own steps
  count as they end. Once a saved run says something, `proofkin squad list` ends with each
  member's typical check times by folder, as in `w1  in app: lint 3.1 s, test 4 min (last
  run timed out)`, and the web UI's **Squads** card shows the same under each member
  (*Typical check times in app: …*).
- **Steps go where they should finish soonest.** When every member a squad step (`#any`
  included) could go to, after the rules above that leave members out (a timed-out check,
  a machine under a floor, a Rust toolchain or another tool that will fail, a full queue, the boss's own
  machine), reports its machine's resources and has a recent passing run of the step's
  checks in its folder, the boss forecasts each one from what it already knows, with no
  model call: a 5-minute allowance for the model for each round of tasks ahead of the step
  there (and its machine's task budget) and one for its own, then its checks' typical time
  there, stretched while they want more of its processors than are idle (as their measured
  processor time says). Its checks start no sooner than the heavy steps of the plan already
  running on that machine should end (a step whose checks typically take 5 minutes or more:
  what is left of its running check's usual time, else all of its checks' time). The step
  goes where it should finish soonest, and:
  - not where its checks' typical peak memory would leave less available than the
    machine's memory floor, or whose processors are past its CPU ceiling (90%, or the
    limit set with `proofkin agent limits --cpu-ceiling`, see **Limits per agent**), while
    another member has room;
  - for a heavy step, not on a machine already running one of the plan's heavy steps while
    another machine has room.

  Its progress says why when that isn't the least busy member first by name: *on
  belton-devbox-ai: 70% CPU free, claims usually 9 min there, expected to finish in 14 min,
  belton-devbox's in 20 min; belton-devbox skipped: 2 builds running on its machine*. The
  forecast only orders the members those rules and the owner's limits leave, and the
  worker's own admission still decides when the step starts. When one member has no
  telemetry (an older agent, or no run in that folder yet), members are ordered as above.
- `timeout=30m` (`s`, `m`, `h` or `d`, up to 7 days) cancels a step that runs longer, on
  every peer working on it; it fails with the reason, saying how long it ran and how long it
  had waited (*cancelled: it took longer than its timeout=1h: it ran 1 h and had waited
  50 min*). Only the time its task runs counts: the clock starts when its member starts the
  task. Like paused time and time the machine sleeps, the time the step waits at a member
  before its task starts doesn't count: for a free slot, its machine or a folder, or for its
  peer to upgrade or come back. The clock stops again if the step goes back to waiting
  (moved, or queued again after a refusal), and a step moved while it runs starts its clock
  again on the new member, counting only the time it runs there. Once its task runs, its
  card says how much of its timeout it has used (*Timeout: ran 16 min of its 1 h*). Work
  the boss does itself (a sign-off, a `@workiq` step, a pull request it follows) counts
  from its start. To give a step its timeout cancelled more time, resume it with a new
  timeout ([resuming a run](#run-resume)).
- A step starts when the steps it waits for (`after`) are done, and gets what each was asked
  (up to 1,000 characters) and its result (up to 8,000 characters) ahead of its prompt.
  Steps without dependencies run at once.
- If a step fails, the steps that depend on it are **skipped**; independent steps still run.
  Unknown steps, duplicate ids and dependency cycles are rejected before anything runs.
- A delegated task uses the peer's allowlist, folder grants, hourly limit, access level
  and audit log. Squads live only in the boss's profile
  (`squads.json`); members just see tasks from the boss.
- `NAME [after STEPS] online @peer`, `NAME [after STEPS] pause @peer`, and
  `NAME [after STEPS] offline @peer [now]` change one peer's availability. These steps take
  no folder, options or task text. The boss sends a control request, not a task, and signs
  its outcome. The peer must let the boss control it, unless it's the boss's own digital
  worker. A task waiting for a peer paused or taken offline by a plan continues once the
  peer is brought back online, by a later step or by a person.
- With a [tracker](#tracked-work) linked, each run is a GitHub issue and each step a
  sub-issue on your project's board, which follows the run: `track: #12` works on issue 12,
  `issue=#15` makes a step work on issue 15, and `track: off` leaves a run untracked.
- `workiq=all` or `workiq=email,files` makes a step search your Microsoft 365 first; see
  [Microsoft 365 search in a step](#microsoft-365-search-in-a-step-workiq).

Run it with `/plan plan.txt`, or in the web UI's **Plan** mode. The web UI shows the plan as
one card: a bar of its steps (done, running, failed), the steps in the order they can run
(each column waits for the one before), and each step as a task that waits, runs, finishes
or is skipped. Cancel on the plan or any of its steps stops the whole plan. On the
terminal, use `/cancel <n>` (see `/tasks`). The cancelled run is saved under `runs/`:
steps that ended keep their results, signed evidence and patches, and unfinished steps
are marked **cancelled**. Its report says the run was cancelled and by whom.

<a id="plan-resume"></a>

**A plan run goes on after its agent restarts.** The web UI keeps each plan run in the
profile (`runs-in-progress\`) as its steps are sent and end: the steps that ended, with
their results and patches, and each step's task exactly as it was sent, with its id. When
the agent starts again, the run goes on as the same run, once its peers have connected
again (it waits up to 30 seconds for them):

- A step that ended before keeps its result; it isn't run or reported again.
- A step that was running is waited for again: the same request goes to its peer, which
  goes on with the task if it is still running it, or sends the result it kept if it
  finished while the agent was away. The step only runs again if the peer has neither
  (for example, because the peer itself restarted). The agent waits up to 15 minutes of
  awake time for that peer; after that the step fails (a squad step can move to another
  member).
- A sign-off is asked again under the same request, without duplicating an approval
  that's still open. One its approver on another agent answered while the agent was away
  isn't asked of them again: their agent keeps the answer for 24 hours and gives it to the
  request asked again. Remote approval requests still use the ordinary task grace.
- A pull request step's peer reviews are asked for again, but a peer doesn't review the
  same head twice: asked again, its agent gives the review it is running or posted (kept
  for 24 hours), and nothing more goes on GitHub.
- The steps after them run as usual, the run's issues on GitHub are the ones it had, those
  its steps got after it started included (nothing is made again; the step issues GitHub's
  limit still held back are made once it allows), and the run is saved once, when it ends.

So a web UI plan's remote steps aren't cancelled when the agent stops: its peers keep
working for up to 24 hours without it, and keep their results for 24 hours after finishing.
The restarted agent has two minutes after reconnecting to ask for its running steps
again. Task ids go on after a restart (`next-task-id`), so a peer never takes a new task
for one it is still running. An explicitly cancelled run isn't restarted automatically;
resume it from its saved record instead. Leaving the terminal prompt cancels and saves
any `/plan` run still going.

<a id="plan-pause"></a>

**A running plan, or one of its steps, can be paused.** In the web UI, **Pause plan** on
its card in **Tasks** or in the [Plans view](#the-plans-view); on the terminal, with the
agent's web UI running:

```powershell
proofkin plan pause 12 --profile boss                # the whole plan
proofkin plan pause 12 --step review --profile boss  # one step
proofkin plan resume 12 --profile boss               # or --step review
```

- **A paused plan** starts no step that hasn't started. Steps already running finish (stop
  one with its own **Stop step**). A pull request step makes no review, conflict or CI
  round and doesn't merge: it still follows the pull request, and goes on with its rounds
  once resumed. Its card says **Paused**, who paused it and when, and offers **Resume
  plan**, which goes on where the plan left off: the waiting steps start once their
  dependencies allow.
- **A paused step**: **Hold step** on a waiting step keeps it from starting; the rest of
  the plan goes on, but the steps after it wait. **Stop step** stops a running step (its
  peer is told to stop, as for **Cancel**); its chip and card say **Paused**. **Pause
  step** on a running pull request step pauses its rounds, as for a paused plan. A round
  in progress stops at once: its peer drops it, with its model and checks and what it
  changed and hadn't committed, and its card says which round it stopped. While a round
  runs, **Pause step** asks first and names the round.
  **Resume step** starts a held or stopped step again, alone, reusing the plan's finished
  work as resuming a stopped run does; a pull request step goes on with a new round.
- Pauses are kept with the run (`paused` in `runs-in-progress\<plan>.json`), so a paused
  plan or step stays paused when the agent restarts. Paused time doesn't count toward a
  step's `timeout=`, and nothing resumes a pause by itself: not the boss's
  [automatic resumes](#what-the-boss-does-by-itself), which only resume ended runs. The
  run's [plan record](#tracked-work) says *paused by* who and since when, and names the
  paused steps.
- The web UI does it with `POST /api/plans/{id}/pause` and `POST /api/plans/{id}/resume`
  for the plan, and `POST /api/plans/{id}/steps/{step}/pause` and `.../resume` for a step
  (`id` is the plan's task number). Each answers `{"message": …}`, 404 for a plan not
  running here or an unknown step, and 409 when it is already so or the step has ended.
  Each step's task (`GET /api/state`, `tasks`) shows `paused`: `plan` and `step`, each
  with who paused it (`by`) and when (`at_ms`).

<a id="plans-that-wait-and-plans-that-touch-the-same-files"></a>

**A plan can wait for an issue or another plan.** Plans that must run in order don't
need a script that polls GitHub: give the later one `wait:` lines (several if it waits
for several things):

```text
wait: #1037
wait: plan 187
fix @alice:app verify=test Build the settings form on the new page
```

- `wait: #N` (or `wait: owner/repo#N`) holds the whole plan until that issue is closed as
  completed, or that pull request is merged. The issue must be in the plans' tracker
  repository (`tracker:`, or the profile's tracker link); the boss asks GitHub again
  every minute.
- `wait: plan N` holds it until plan N (its task number) has finished with every step
  done and its pull requests merged. If plan N is resumed, the plan waits for the run
  that resumes it.
- A waiting plan starts no step; its card says what it waits for, for example
  *Waiting for #1037 (Settings page) to merge* or *Waiting for plan 187 (Parser) to
  finish and merge its pull requests*, and the feed says when it starts.
- If what it waits for fails, is cancelled, or is closed as not planned (or a pull
  request is closed without being merged), the plan waits for its owner and says why,
  for example *Waiting for you: #1037 (Settings page) was closed as not planned*.
  **Start without waiting** on its card starts it anyway (`DELETE
  /api/plans/{id}/waits`), as **Start now** does in the [Plans view](#the-plans-view) once
  you confirm; otherwise cancel it.
- The plan check (and starting the plan) refuses a `wait: plan N` for a plan that isn't
  running and didn't run here, and an issue outside the plans' tracker repository. A plan
  that has just ended still counts until its record is saved (the boss first waits, up to
  three minutes, for the run's issues on GitHub to catch up): a plan started then waits
  for it as for a running plan, until that record says how plan N finished.
- Waits are kept with the run (`paused.waits` in `runs-in-progress\<plan>.json`), so a
  plan still waits after the agent restarts. A run that resumes a stopped one doesn't
  wait again.

**Plans that change the same files are shown before they conflict.** When a plan is
checked or started, the boss lists the files its steps change (paths such as
`ui/app.js` or `src/plan.rs` in the step text) and compares them with those of the
plans running here and the open pull requests of the same repository (when the profile
is signed in to its GitHub host). A path a step names only to read doesn't count: after
*Read first*, *Follow*, *see* or *following*, between *as* and *does* (*as ui/plan.js
does*), and the list under a `Read first:` line. Once a step has a commit, the files it
changed replace the guess from its text, on both sides; a step with an open pull request,
and an open pull request of the repository, count that pull request's diff. A plan that
waits for one of a running plan's open pull requests (`wait: #1082`) doesn't count the
files that pull request changes as shared with that plan, even where that plan's commits
changed them, unless the text of that plan's steps names them, as those steps may still
change them. The plan drafter writes what a step changes apart from what it reads, so its
plans count right.
The plan check lists each overlap, for example *This plan changes ui/app.js, like plan
175 (open pull request #1082)*, with **Run after it**, or, when the files come only from
the running plan's open pull requests, with **Wait for #N** for each of them first, such
as **Wait for #1082**, then **Run after plan 175**. The plan's card shows them on one
line marked *Warning*, files that both sides change for sure first, for example *Shares
files with 2 plans: ui/app.css (plan 284, #1167), docs/ux-guidelines.md (plan 241). Both
run: their pull requests may conflict.* Its **Details** list each overlap with **Run
after it**:

- In the plan check, **Run after it**, or **Run after plan 175** beside **Wait for #N**,
  adds the `wait:` line (`wait: plan 175`, or `wait: #1082` for a pull request of the
  plans' tracker repository). **Wait for #1082**, offered only for pull requests of that
  repository, adds `wait: #1082`: the plan waits for that pull request to merge, not for
  the rest of plan 175.
- On a running plan's card, it holds the plan the same way: steps already running
  finish, and no other starts until that plan is done (`POST /api/plans/{id}/waits`
  with `{"wait": "plan 175"}`; 400 for a plan that can't be waited for, such as itself
  or one that waits for this plan, 404 for a plan not running here, and 409 for a wait
  it has already).
- It is a warning only: plans that overlap both run side by side, unless one waits for the
  other. A repository's [plan conventions](#drafting-a-plan-with-a-model) can add those
  waits (`wait: overlapping`).

Each step's task shows them in `paused`: `waits` (each with `wait`, its card `text` and
`blocked` when it waits for its owner) and `overlaps` (each with its `files`, the `plan`
or `pull` it shares them with, its `message`, the `wait` that **Run after it** adds, the
`pulls` the plan could wait for instead when the files come only from the running plan's
open pull requests, and `sure`: for each file both sides or one side change for sure,
2 or 1).

<a id="plan-priority"></a>

**A plan has a priority: where work waits for room, the higher goes first.** A plan's
priority is `urgent`, `high`, `normal` or `low`. Its `priority:` line, before the claims and
steps, says which (in any case, at most one; the plan check refuses another value), and a
plan without one is `normal`. You can change it while the plan runs or waits.

```text
priority: urgent
about: Nobody can sign in
fix @alice:app verify=test Fix the sign-in redirect loop
```

Wherever work waits for room, the boss starts it by priority, then by the order you set by
hand, then first come, first served:

- **Steps waiting at the boss.** A step that waits for its squad (`#any` included) or its
  peer to take it (for a free folder, a member that resumes, a queue with room, or a member
  other than the one whose work it checks) waits in one line that all the boss's plans
  share. It goes to a member only when no step ahead of it in line would take that member:
  when a member frees up, an urgent plan's step takes it before a normal plan's that has
  waited longer, and a step behind still takes a member no step ahead of it would. While a
  step ahead takes the member it could have had, its progress says *waiting for its turn:
  2nd in line for #devboxes*.
- **Steps queued at a peer.** A step sent to a peer that can't start it yet waits in that
  peer's queue at its priority, and so do a pull request step's rounds. A peer on this
  release starts its queue by priority, then in the order the tasks came. Your own order
  (as you moved your steps by hand, else when each began to wait) only orders your steps of
  one priority among the turns they hold there, never ahead of another boss's task. Tasks
  that aren't a plan's step (**Run task**, `/delegate`), and tasks from a boss on an older
  release, are normal. When a queued step's priority or place changes, its peer is told at
  once and gives it its new turn. A peer on an older release keeps its queue first in,
  first out. A squad step queued at a member still moves to another member that can start
  it now ([above](#squads-and-plans)), in its turn in the boss's line.
- **Only the peer's owner's own bosses jump its queue.** A priority above normal starts a
  boss's tasks ahead of other bosses' only when that boss is [the peer's owner's
  own](#your-own-peers). Another person's boss's tasks wait as normal among the others', in
  the order they came, however urgent their plans: its priority only orders its own tasks
  there, an urgent one in the first of the turns they hold. So another person's urgent plan
  can't hold back the peer's owner's work, nor another boss's that waited longer. Its card
  says so (*3rd in line on carols-box, which ranks it as normal among other bosses' tasks*).
  The peer's owner can let every boss's priority count, with `proofkin agent limits
  --honor-priority all --profile worker` (`--honor-priority own`, the default, or `--reset`,
  goes back); no boss can change it.
- **Plans waiting on overlapping work.** Where the [plan
  conventions](#drafting-a-plan-with-a-model) say `wait: overlapping`, plans that reach
  their start at once and change the same files start by priority, then the order you set
  by hand, then the one you ran first: the plan ahead starts, and the other waits for it
  (*Plan 12 doesn't start yet: it changes the same files as plan 11 (wait: overlapping)*).

Priority never stops a step that runs, nor moves it: it only decides which waiting work takes
room as it frees up, so a step whose model has started goes on, whatever its plan's priority
becomes.

- **The drafter** writes `priority:` only when your goal or the issue says how much the work
  matters, and otherwise leaves the plan normal (see [what the model
  gets](#drafting-a-plan-with-a-model)). A plan drafted for an issue with a priority label
  takes its priority from it: `P0` urgent, `P1` high, `P2` normal, `P3` and `P4` low; when
  that label changes while the plan waits or runs, so does the plan's priority, and the feed
  says so ([Fix main first](docs/fix-main-first.md#priority-from-labels)).
- **Priority on a plan's card.** In **Tasks** and in the [Plans view](#the-plans-view), a
  plan's card says its priority while the plan runs or waits: *Urgent priority* and *High
  priority* on a badge, *Normal priority* and *Low priority* in plain words. **Priority**
  among its buttons is a menu of the four, the plan's checked, each saying what it does.
  Choosing another changes the plan's priority at once (the menu says **Saving…**
  meanwhile): its steps that wait for room take their places at the new priority, at the
  boss and in their peers' queues, and its steps that run go on. The feed and the [audit
  log](#audit-log) record each change (*Plan 12's priority set to urgent (was normal) by
  you*). A team run this agent leads for a peer has no **Priority**.
- **A waiting step's place** shows on its card in **Tasks**: *2nd in line for #devboxes*
  while it waits at the boss, *2nd in line on belton-devbox* in that peer's queue (other
  bosses' tasks counted; *2nd in line on carols-box, which ranks it as normal among other
  bosses' tasks* on another person's peer, [above](#plan-priority)), or *2nd of your steps in
  line on w1* on a peer on an older release. The Plans view lists it on its plan's card
  (*fix: 2nd in line on belton-devbox*), and each peer's card lists your tasks in its queue,
  next first.
- **A step that waits long moves up.** A step that has waited for room past the limit (two
  hours unless you set another, below), at the boss or queued at its peer, moves up one
  priority, once: low to normal, normal to high, high to urgent. It waits at that priority
  from then on, ahead of the steps of that priority that began to wait after it. Its card
  says so (*2nd in line on belton-devbox · moved up to high for waiting long*), and its peer
  is told. If its plan's priority is then raised above that, it waits at its plan's; if
  lowered, it keeps the one it moved up to.
- **Moving work by hand.** In the Plans view, **Move up**, **Move down** and **Move to top**
  move a plan waiting to start among the plans waiting at its priority, while another waits
  there, and a step that waits for room among the steps waiting where it does at its
  priority: in the boss's line, those waiting for the same squad or peer; in a peer's queue,
  your steps queued there. A step's buttons are under its line on its plan's card, as its
  place allows: the first doesn't move up or to the top, the last doesn't move down, and one
  alone there doesn't move. **Alt+Up**, **Alt+Down** and **Alt+Shift+Up** do the same on a
  plan's card or its buttons for the plan, and on a step's buttons for the step. Nothing
  moves past work of another priority, a plan that has started doesn't move (move its steps
  instead), and a step queued at a peer on an older release doesn't move. The feed says
  where each move put it (*Step fix of plan 12 is 1st in line for #devboxes.*).
- **The order holds across a restart.** A plan's priority as you changed it, the order you
  set by hand, and when each of its steps began to wait (and whether it moved up) are kept
  with the run (`order` in `runs-in-progress\<plan>.json`). When the boss restarts, the plan
  keeps its priority, and its steps that still wait take their places again, their wait
  counted from when it began. A run you [resume](#run-resume) is a new run, at its plan's
  `priority:` line.
- A plan run from the terminal (`/plan`) sends its steps at its priority too, but you can't
  change its priority or order.
- The web UI does it with `POST /api/plans/{id}/priority` and `{"priority": "high"}` (`id`
  is the plan's task number): it answers `{"message": …, "priority": …}`, 404 for a plan not
  running here, 409 for the priority it has already, and 400 for another value.
  `POST /api/plans/{id}/order` with `{"to": "up"}` (or `"down"`, `"top"`) moves a plan
  waiting to start, answering `{"message": …}`, and
  `POST /api/plans/{id}/steps/{step}/order` with the same moves a step, answering
  `{"message": …, "line": …}` with its new place. They answer 404 for a plan not running
  here or an unknown step, and 409 for a plan that has started, a step that doesn't wait for
  room (one that runs), one queued at a peer on an older release, or a move past the first
  or the last. `GET /api/plans/raise-after` says the limit in minutes (`{"minutes": 120}`),
  and `PUT /api/plans/raise-after` with `{"minutes": 60}` sets it (at least 1).
- Each step's task (`GET /api/state`, `tasks`) shows its plan's priority
  (`plan_run.priority`, left out for normal) and, while it waits in the boss's line, its
  place there (`card.line`: `place`, `of`, the `priority` it waits at, and `raised` when
  waiting long moved it up). Each peer (`peers`) has `queue`, your tasks waiting there for a
  slot: whether it starts its queue by priority (`ranked`), how many tasks wait there in all
  (`queued`), and yours, next first (`tasks`, each with its `task_id`, `place`, `origin` and
  `rank`, and `as_normal` when the peer ranks it as normal among other bosses' tasks, though
  its priority is higher).

<a id="plan-move"></a>

**A step that hasn't started can move to another peer or squad.** A step waits on its
peer for a free slot, or for the peer to resume, while another peer may be idle. In the
web UI, **Move…** on its chip, or **Move to…** on its card in **Tasks**, opens **Move
step**: pick a connected peer that offers the step's folder, or a squad, and **Move
step**. On the terminal, with the agent's web UI running:

```powershell
proofkin plan move 12 build @w2 --profile boss        # to a peer
proofkin plan move 12 build '#devboxes' --profile boss # to a squad
```

- Only a step that hasn't started moves this way: one waiting, waiting for its peer, or
  queued on it (a queued one is taken back from its peer first). A running step moves too,
  as [below](#plan-move-running). It keeps its folder (`@w2`, not `@w2:app`), and goes
  there only if that peer, or a member of that squad, can run it: its provider, folder,
  checks and access. Sign-off, team, availability and `@workiq` steps don't move, nor a
  pull request step before its pull request is open.
- **A pull request step follows the branch.** The pull request step that opens a moved
  step's work goes to the peer that made it, as the routing rules for squads say, so the
  move is refused when that peer can't open it (*for pull request step ship (folder 'app'
  on w2 doesn't take pull request steps …)*).
- The card shows where the step goes now and, once it runs and once it is done, who moved
  it, from where and why (*moved by you from w1*), as the run's record does.
  Moves are kept with the run (`moves` in `runs-in-progress\<plan>.json`), so they hold
  when the agent restarts.
- **A pinned step can have a fallback.** `build @belton-devbox-office2:proofkin or
  #devboxes move-after=15 Build it` runs on that peer, but goes to the squad instead:
  - at once, when the peer isn't connected, turns the step down, or goes away;
  - after waiting there `move-after=` minutes (1 to 1440, default 10) for a free slot or
    for the peer to resume, as a [held-back squad step](#squads-and-plans) moves. Its card
    says **moved here**: *it waited 15 minutes on belton-devbox-office2: …*.

  The fallback takes no folder (the step keeps its own), and only a step pinned to a peer
  has one: not a squad, sign-off, pull request or team step. The plan check refuses a
  fallback that isn't a squad, and says when the peer isn't connected (*w1 is not
  connected: it goes to #devboxes instead*). A fallback never goes to an agent on the
  boss's machine while [work is kept off it](#work-off).
- The web UI does it with `POST /api/plans/{id}/steps/{step}/move` and
  `{"to": "@peer"}` or `{"to": "#squad"}`, with `"why"` for a reason if you give one (at
  most 300 characters). It answers `{"message": …}`, 404 for a plan not running here or an
  unknown step, 400 for a place that can't run it or a reason too long, and 409 for a step
  that ended, can't move, already goes there or already runs on that peer.

<a id="plan-move-running"></a>

**A running step can move too: it stops on its peer first.** **Move to…** on a running
step's card (or **Move…** on its chip) opens **Move step**. It says how far the step got
(*attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check test*, or a pull request
step's round), what **Move now** drops (*worker stops it and its check test now, dropping
what attempt 2 of 3 hasn't committed: 3 edits to 2 files*), and that a review or CI-fix
round's uncommitted changes go with it. Add a reason under **Why** if you like, then **Move
now**, or **Move when this attempt ends** (**Move when this round ends** for a pull request
step's round), the main button while a round runs or an attempt another may follow, as
below:

- Its peer stops the step at once, its model and its checks, and it runs on the peer or
  squad you picked, from the start, in the same folder. A step that makes Microsoft 365
  changes doesn't stop to move once it started (none is made again).
- **A pull request step moves once its pull request is open**, to a peer, or a squad with
  a member, whose folder of the step takes over pull requests (pull requests, worktrees
  and edit access) and is linked to the pull request's repository. Its peer stops: a
  conflict round in progress stops, and what it changed and hadn't committed is dropped.
  The peer it goes to takes the pull request over, as after a [resume](#run-resume), and
  goes on with the next round. This holds however the step came
  to follow it: it opened it, or took it over from another peer, through any number of
  moves, after the boss restarts, and while the boss waits for a peer that dropped to come
  back. When it can't be taken over where you move it, **Move to…** refuses, saying why,
  before anything stops the step, which runs on where it was: the place can't take it over
  (*folder 'app' on w2 isn't linked to the repository of pull request #7*), or the boss
  can't hand it on (*step ship can't move: …*).
- **A review or CI-fix round in progress goes with it.** Its peer stops the round and hands
  on what it changed and hadn't committed, as a patch, with its model's answer once the
  model had finished. The peer it goes to applies the changes in that round, on the same
  head, and runs the round's checks on them again rather than starting the round over:
  without running a model when the answer came with them (the move came while the round's
  checks ran), else its model goes on from them. Its card says so (*review round 1 of 3:
  applied what w1's round changed and hadn't committed before the step moved here; its
  checks run on them again*), and so does the round's report on the pull request. If the
  changes don't apply there, or the pull request's head moved, the round starts over. The
  boss waits up to a minute for the peer it stops to answer. A peer on an older release
  doesn't hand its round on, or starts it over. A round waiting to try again after its model
  timed out hands on the work it kept for that try the same way
  ([#1677](docs/troubleshooting.md#when-a-rounds-model-times-out)).
- Its card says who moved it, from where and why (*moved by you from w1: w1 is
  overloaded*) while it runs there and once it is done, and so does the run's record
  (`note` of the step's state in its `run.json`).
- **Or it moves once its attempt ends**, so the attempt isn't lost. Moved with **Move when
  this attempt ends** (`"when": "attempt_end"`), the step goes on on its peer until the
  attempt its model is on ends (for a pull request step, its review, CI or conflict round in
  progress), its card saying where it goes (*moves to @w2 once attempt 1 of 2 ends (moved by
  you)*). It then moves as above, as its next attempt begins or the pull request step waits
  again. It doesn't move if that attempt or round finishes the step. A move now takes its
  place. Such a move isn't kept if the boss restarts: the step then stays where it runs.
  A step on its last attempt only moves now, as that attempt ends it, done or failed. Most
  steps make one attempt (`attempts=` gives more): for them the dialog offers only **Move
  now** and says why, and a move asked for once their attempt ends is refused (409).
  Between a pull request step's rounds nothing is dropped, and the dialog only offers **Move
  now**.
- `GET /api/plans/{id}/steps/{step}/move` says how far a running step got, for the Move
  dialog to say what moving it now drops: its `peer`, the `attempt` and `attempts` its
  model is on (of the round, for a pull request step), a pull request step's `round` in
  progress, the model's `tool_calls`, `edits` and `files` in that attempt, the `check` it
  runs, all of it in words (`progress`), `when` it may move (`now`, and `attempt_end`
  while a round runs or an attempt another may follow) and `moving_to`, where a move asked
  for once it ends takes it. A step that hasn't started answers `"running": false`.

<a id="plan-move-all"></a>

**A plan's or a peer's steps move at once.** When a machine must go away or is
overloaded, you needn't move its steps one by one:

- **Move to…** on a plan's card moves all its steps that haven't ended. **Move its steps
  to…** on a peer's card (under **Details**) moves every step of the plans running here
  that is on that peer: running there, or waiting to go there. Both open the Move dialog:
  pick a peer or squad, add a reason under **Why** if you like, and **Move steps**.
- Each step moves as it would alone: a running step stops on its peer first, as
  [above](#plan-move-running), and a waiting one moves before it starts. A step that can't
  move stays where it is (a sign-off, a pull request step whose pull request isn't open,
  one that already goes there), and the answer says which and why (*Moving 2 of plan 12's
  steps to @w2: build (stops on w1 first), test. Not moved: step ok can't move: a sign-off
  waits for its person.*).
- Each moved step's card and the run's record say who moved it, from where and why, as
  for one step.
- The web UI does it with `POST /api/plans/{id}/move` and `POST /api/peers/{id}/steps/move`
  (the peer's endpoint id), with `{"to": "@peer"}` or `{"to": "#squad"}` and an optional
  `"why"`. They answer `{"message": …, "moved": [{"plan", "step", "from", "message"}],
  "kept": [{"plan", "step", "error"}]}` (`from`: the peer a running step stops on). When
  no step moves, they answer 400 if none could run there and 409 otherwise, with why for
  each step; 409 too when there is no step to move, 404 for a plan not running here, and
  400 for moving a peer's steps to that peer, a peer not on the allowlist or a reason too
  long.

<a id="plan-gone-peer"></a>

**A gone peer's steps move at once.** When a peer goes away on purpose, its steps don't
wait for it: the boss doesn't give it 15 minutes to reconnect, nor wait up to an hour for
it to come back. A peer is gone on purpose when you remove it from the allowlist in the web
UI (**Remove peer**, `DELETE /api/trust/{id}`) or [revoke it](#rotating-and-revoking-keys),
or when it stops on purpose and [says so](#internet-p2p) first (*w1 stopped before it
finished the task*).

- Removing a peer tells it to stop the steps it runs for you (their models and checks), and
  they end at once. A peer that stops ends them itself.
- A step a model runs that was on a squad, or pinned to that peer with a
  [fallback](#plan-move) squad, goes to another member of its squad at once, as a turned-down
  step does. No step goes to the gone peer while its connection closes.
- **If no member can take it, it waits at the boss** and its card says why (*waiting for a
  member of #devboxes to take it: w1 stopped on purpose; no online member of squad
  #devboxes can run it*). It goes to the first member that can, or wherever you move it.
- A step pinned to a peer you removed, with no squad to go to, waits at the boss too (*w1
  was removed from the allowlist: it waits here until w1 is allowed again and connects, or
  you move it (Move to…)*). One pinned to a peer that stopped fails as before, and the
  boss [resumes it](#run-resume) once the peer is back.
- A pull request step isn't moved this way: it is resumed and its pull request taken over,
  as before. A peer that connects again is no longer gone.

<a id="run-resume"></a>

**A run that stopped can be resumed.** A run that ended with a step failed, cancelled or
not run is resumed as a new run of the same plan, which records the run it resumes
(`resumes:` in its `run.json`; its report, `runs show`, says so):

```powershell
proofkin runs resume <id> --profile boss                        # run the steps that did not finish
proofkin runs resume <id> --on review=@fast:app --profile boss  # ... on another peer or folder
proofkin runs resume <id> --send-back review --note "keep the API as it is" --profile boss
```

- **What is reused**: the steps that finished keep their signed results and their work (their
  patches), as after a restart, and get no task. Their records must check out (signatures
  and patch hashes); if one doesn't, resuming is refused, naming the step and why.
- **What runs**: the failed, cancelled and skipped steps, in plan order, and the steps after
  any step done again, sign-offs included, since their results were about the old work.
- **Run it again** (the default): a failed step runs again where the plan put it, or on
  another peer or folder the plan check accepts (`--on STEP=@peer:folder`, or
  `#any:folder` for the least busy peer that can run it), for example a faster worker for
  a review that ran out of time. For a step with `apply=`, the places on peers other than
  the one that made that work are listed first.
- **A new timeout**: a step that runs again can run with another timeout than the plan
  gives it, written as the plan's `timeout=` (such as `2h`; at most 7 days), say a step its
  timeout cancelled that needs more time. [**Resume…**](#web-ui-resume) offers one for such
  a step, and the API takes one (below); `proofkin runs resume` doesn't. The step keeps it
  after a restart, and a later resume of its run keeps it too.
- **An open pull request** goes on without opening a new one. **Resume…** lists other
  connected peers whose folder is linked to the step folder's GitHub repository, takes
  pull request steps and gives the boss edit access: for example, **go on from
  belton-devbox:proofkin (same repository)**. Choose one there, or use
  `--on STEP=@peer:folder`. If the original peer can't take the step, the default picks
  an eligible folder or has the boss watch for merging only, in that same repository.
  **A step that was on a squad stays in it:** it goes on only with a member of that squad
  as it is now (the peer that followed it while it is still one, else another member that
  can take it over), never another peer on the allowlist. When no member can, the boss
  watches it, saying so (*… because w1 was gone and no other member of #devboxes can take
  it over*), and so does an automatic resume's message.
  If an older receipt doesn't name the step folder's repository, the step waits for the
  original signer or a person. The boss doesn't move it or watch it on its own.
- **Send its work back** (`--send-back STEP`), for a failed step that builds on a model
  step's work: the step it applies (`apply=`), else the model steps it runs after that
  committed work. Those are done again first, each from its own earlier work (merged onto
  the repository as it is now), told as external content what the failed step found
  (*Step review on worker found these problems in your work:* and its result) and your
  `--note`. Then the failed step runs again, on the new work. It is the rework a sign-off's
  **Ask for changes** does, with the failed step's result as the note. If the step it applies
  or opens as a pull request left no work, `--send-back` runs that model step first with your
  note, without an earlier patch. This also works if the later step was skipped because the
  model changed nothing. Without `--send-back`, resume simply retries the failed model step
  and runs what comes after it.
- Only the agent that ran it resumes a run, and not while the run, or a run resuming it, is
  still going. A tracked run goes on on its run issue on GitHub, taking up its steps' open
  sub-issues; an untracked one resumes untracked.
- `proofkin runs resume` runs the profile's agent, so that agent must not be running; it
  asks you for your sign-offs on the terminal. In the web UI, [**Resume…**](#web-ui-resume) on
  the run's plan card or in its evidence run does it. The web UI resumes a run with
  `POST /api/runs/{id}/resume` and `{"steps": {"review": {"how": "send_back"}}, "note": "…"}`
  (or `{"how": "again", "on": "@fast:app"}` for a step, and `{"how": "again", "timeout": "2h"}`
  to run it with a new timeout), answering as `POST /api/plans` does. A run's details
  (`GET /api/runs/{id}`, `resume`) say what resuming it would reuse and run, how each step
  ended and the steps it runs after, and for each failed step the steps its work could be
  sent back to, what would run then, the other peers and folders the plan check accepts for
  it, and its timeout as it ran (`timeout_secs`) and, when its timeout cancelled it, how long
  it ran and had waited (`timed_out`: `ran_secs` and `waited_secs`, null where its run
  didn't say); or why it can't be resumed (`refused`).
- A run is resumed once. Requests to resume it that arrive together start one run; the
  others are refused with 409, saying it is being resumed or was resumed. A manual resume
  takes over an automatic one that is still pending, and the boss then leaves that run alone.
- `GET /api/state` lists the automatic resumes still pending (`auto_resumes`: the `run`,
  when it is due as `due_unix`, `try_number` of `tries`, and the `reason` it stopped) and,
  for each run that resumes another or is resumed, saved or still going, what it
  `resumes` and the runs it was `resumed_by` (`run_links`). A link of a run the boss resumed
  by itself says which try it was (`automatic`: `try_number` of `tries`); other links have
  no `automatic`. `GET /api/runs` adds both lists (`auto_resumes`, `run_links`) to its answer.
  The agent keeps both lists and reads the saved runs for them again only once a run starts,
  is saved or ends, or a pending automatic resume is made, taken over or given up: while
  nothing changes, `GET /api/state` reads no saved run.

The boss also [resumes machine stops automatically](#what-the-boss-does-by-itself), with
the same reuse and evidence checks as **Resume…**. The new run shows inside the old run's
plan card, and their evidence runs link to one another. If the peer following an open pull request hasn't come back within an hour,
automatic resume moves the step to an eligible peer or has the boss watch it, but only
in the repository recorded for the step's folder. The feed names the new peer and why
it took over. Use **Resume…** to take over a run without waiting for the boss. To tell
whether a run was resumed, and why a second resume is refused, see
[Did it resume?](docs/troubleshooting.md#did-it-resume)

#### What the boss does by itself

While the boss runs, it resumes a plan that stopped because a peer stopped or could
not be reached, the worker reported a stopped model run or check (such as a timeout or
an out-of-memory error), or GitHub still refused a pull request push after its retries.
A dropped connection alone doesn't stop a step: the boss gives the worker up to 15 minutes
of awake time to reconnect before failing the step. The boss waits five minutes before
the first resume and twenty before the second. A squad step goes to another able member,
using the least loaded machine first; a named peer has up to an hour from the stop to
reconnect. A resume places steps as a run does: a squad or `#any` step doesn't go to a
member whose provider refused its model at session start in the last 30 minutes
(`proofkin plans model-refusal <minutes> --profile boss` changes this), or whose model list
lacks the model or is empty, and a step pinned to a peer that refused its model waits for it,
saying why on its card
([A peer whose provider refuses the model](docs/troubleshooting.md#a-peer-whose-provider-refuses-the-model)).
Such a refusal uses up no attempt and never stops a run, so it starts no resume. Each
resume's reason and try number are in the feed (on the terminal, in the output) and the
evidence run. After two automatic resumes the boss tells the owner if the plan stops again.
Checks that ran and failed, rejected sign-offs, cancelled runs, and work a model says it
can't do wait for the owner.

Automatic resumes are on by default. Change this in the **Plans** card or with
`proofkin plans auto-resume on|off --profile boss`. To turn them off for one plan, add
`resume: off` to its text. Manual resumes are still available. How to tell that a resume
happened, or is still to come: [Did it resume?](docs/troubleshooting.md#did-it-resume)

**Fix main first** (#1879, on by default): the boss takes the open issues labeled `P0` of
the repositories it links as urgent work, triages them, starts the plan that fixes main and
holds other merges until it passes; see [Fix main first](#fix-main-first) below.

The boss can also [answer your plan sign-offs](#squads-and-plans) when you turn on **delegated
sign-offs** in the **Plans** card or run `proofkin plans delegate on --profile boss`.
This is off by default. With **Delegated knowledge approvals** on (**Settings › This agent**,
also off by default), it approves for you a step's share of a topic beyond its
[sharing scope](docs/knowledge-sharing.md#5-delegated-knowledge-approvals), only of a topic
that holds no Microsoft 365 content and isn't marked personal.

Pull request merges wait for you by default. Settings › GitHub and the tracker has one
**Merging** card (#1198): three switches that each show whether they are on, with what they
do under them, and the pull requests held one by one.

- **Merge pull requests automatically** (or `proofkin plans merge auto|owner --profile boss`):
  the boss merges a plan's pull request with your GitHub account once its CI passes and its
  sign-offs are approved. Off, you merge them on GitHub.
- **One at a time (merge queue)**: see [the merge queue](#the-merge-queue) below. It is
  disabled while automatic merges are off, and says why.
- **Hold all merges**: for a release; see [Holding merges](#holding-merges). Its line says
  **Off**, or **On: held by you since 09:00 · 2 ready and waiting**.
- **Held pull requests**: each pull request held one by one, linked, with its plan and step,
  who held it and when, and **Release…**. With none held it says to use **Hold merge** on a
  step's card in Tasks.

With automatic merges on, the boss
uses its own profile's GitHub account, not the folder agent's, and only merges once the
plan's sign-offs are approved, but for those that run after the pull request step, directly
or through other steps: they start only once it is merged, so they don't hold it (#1510).
While a sign-off holds a ready pull request, its step names it in place of who merges it,
for example **ready to merge once sign-off `ok` is approved**. The boss checks GitHub again
and pins the merge to the ready head commit. If it can't merge, the step says why and waits
for you. The boss tries each ready head once; a later commit can be tried when it is ready.
It comments on automatic merges and records them in the feed and audit log.

**When GitHub refuses a merge** (#1132):

- **Refusals that pass are tried again.** GitHub sometimes refuses a merge that works
  moments later: "Base branch was modified" (main moved while GitHub was merging), a server
  error or no answer, a secondary rate limit, or "not mergeable" while it is still
  computing mergeability after main moved. The boss tries again after 10 s, 30 s and 60 s.
  Before each try it checks the pull request as it did for the first (same head, CI green
  on it, no open review thread, not a draft). If an earlier try merged it after all (its
  answer was lost), the boss records that merge once and doesn't merge again.
- **Other refusals aren't.** A required review or check, a merge method the repository
  doesn't allow, a conflict or a head that moved: the merge is left to you at once.
- **The note says when and what.** For example: *the boss left the merge to you: GitHub
  refused the merge at 20:46 (base branch was modified; tried 4 times): …*, followed by
  GitHub's last answer. The step then waits for a person, from that time.
- **Try the merge again.** A step whose merge the boss left to you shows **Try the merge
  again** on its card. Use it, `proofkin pr merge <number|url> --profile boss` (this needs
  the boss's web UI running) or `POST /api/pr/merge` with `{"pr": "1115"}`: the boss checks
  the pull request and merges it as it would have done itself, with the same audit record
  and comment. You can still merge it on GitHub.
- **One merge at a time per repository.** The boss's merges into one repository never
  overlap, across its plans: the next starts once the one before it finished, and checks
  its pull request again, waiting for GitHub to compute its mergeability against the new
  main. With the merge queue this is the queue's order; with the queue off it still holds.

##### The merge queue

With automatic merges on, the boss's **merge queue** merges ready pull requests in turn per
repository, each tested on the latest main; when several are ready, it tests them together
in batches, so a busy repository merges several per CI run (#1174). It is strict by
default; change it with
**One at a time (merge queue)** in Settings › Merging or with
`proofkin plans merge-queue strict|off --profile boss`. On, each pull request is brought up
to date with main and merges only after its CI passes again: slower, but two pull requests
can't break main together. Off, each merges as soon as its CI passes: faster, but pull
requests that pass at the same time can conflict or break main.

- A ready pull request (the sign-offs that hold it approved, its CI passed) joins its
  repository's queue, in the order the pull requests became ready. The others wait while
  the first one merges, or while a batch is tested.
- **Batches.** When two or more pull requests of a repository are ready, the boss tests up
  to 4 of them together, from the front of the queue: it builds a branch
  `proofkin/queue/<n>` from main with each one merged in, in queue order, and CI runs on it
  once. If CI passes, the boss merges them in that order, each pinned to the head CI tested,
  so main ends with exactly the tree CI tested; then it deletes the branch. Each plan
  comments on its pull request's merge and audits it, as for a merge the boss makes alone,
  even when the step saw the merge and ended before GitHub answered the boss: the run then
  goes on until the batch says it merged it (#1878). Change the size
  with `proofkin plans merge-queue strict --batch <n> --profile boss`; `--batch 1` keeps one
  at a time. A pull request that conflicts with main or with those before it in the batch
  takes its turn alone (below), and so does one GitHub refuses to merge, with those after
  it; if a member's head changes or it leaves the queue, the batch stops and the others are
  tested again.
- **A failing batch is split.** If CI fails on a batch, the boss tests its first half, then
  single pull requests, to find the one that breaks it: the others merge, and the one left
  takes its turn alone, with main merged in and CI on the merge. When CI fails there, it
  leaves the queue for its CI-fix round, as below.
- **CI must run on batch branches.** The boss reads the repository's GitHub Actions
  workflows. When none runs on pushes to `proofkin/queue/**`, it keeps one at a time and the
  card says what to add, for example **2nd in the merge queue for acme/app, after #5 · one
  at a time: CI doesn't run on batch branches: add 'proofkin/queue/\*\*' to the push
  branches of .github/workflows/ci.yml**. For example:

  ```yaml
  on:
    pull_request:
    push:
      branches: [main, 'proofkin/queue/**']
  ```

  The boss reads the workflows again every 10 minutes, so batches start once that is on
  main. If CI still doesn't start on a batch branch within 10 minutes, the queue goes back
  to one at a time and says so.
- A pull request that takes its turn alone (no other is ready, CI doesn't run on batch
  branches, or a batch split it out) merges only when its passing CI ran on a commit that
  contains the current
  base branch (main). GitHub's pull request CI tests the head merged with main as main was
  when CI ran: a pull request that merged meanwhile can break the combination without a
  conflict. If main moved since, the boss asks the step's folder agent to merge main into
  the branch, as for a conflict (with a `Fix the merge of main into <branch>` commit if the
  merge fails the step's checks). If the agent can't (it runs a release older than v0.53.0,
  isn't connected, or hasn't pushed within 5 minutes), the boss merges main in itself
  through GitHub's **Update branch** (a merge commit, only while the head is the one it
  checked). Either way CI runs again, and the pull request keeps its first place while it
  does, for up to an hour; the others wait. GitHub's **Ready to merge** isn't enough: it
  doesn't know main moved since the pull request's CI ran.
- If merging main in hits a conflict, only that pull request steps aside: it leaves the
  queue for the step's conflict round, the next one goes on, and it joins again at the end
  once ready. If GitHub refuses the update for another reason, the merge is left to you.
- A pull request whose CI fails, or whose CI on the merge runs longer than an hour, leaves
  the queue (a CI-fix round runs for a failure), and one that waits for
  a person (an unresolved thread, a person-only update, a conflict nobody could resolve)
  leaves so the others go on. Each joins again at the end once ready. A step with
  `update=off` that is behind main is left to you.
- The plan card and `proofkin runs show` show the place, for example **2nd in the merge
  queue for mcbelton/proofkin, after #1082**, or the batch, for example **in batch 2 of 3
  with #1159 and #1170 · CI on the batch, 4 min so far** (before CI: **the boss is building
  the batch**; after: **CI passed on the batch; the boss merges it in order**), and while
  main is merged in, what the queue
  waits for and since when, for example **1st in the merge queue for acme/app: waiting for
  CI on the merge: the boss merged main in through GitHub (its agent runs v0.50.0); it
  keeps its place**. The queue lives in the boss profile's
  `merge-queue.json`, shared by its running plans; an entry whose plan stopped without
  taking it out is dropped after 5 minutes.
- `off` keeps the earlier behavior: each ready pull request merges as soon as its CI
  passed.
- In a [project](#projects-an-app-of-several-repositories), a plan's ready pull request in a
  repository whose changes land later stays out of its queue until the plan's pull requests
  in the repositories that land before it have merged, and then joins at the end: each
  repository's queue keeps the order its pull requests became ready in.

##### Holding merges

You can say "not yet" to one pull request, or to every merge for a
while, for example during a release (#1125):

- **Hold one pull request.** Use **Hold merge** on a running pull request step's card, or run
  `proofkin pr hold <number|url> --profile boss` (this needs the boss's web UI running). Add
  `merge=hold` to the step in the plan text (the builder's **Start with its merge held**) to
  start it held. While held, the step keeps the pull request up to date and ready: conflicts,
  CI fixes and review rounds go on; the boss doesn't merge it. The card says **Ready, held by
  you since 20:58**, or that it isn't ready yet and its progress says why. **Release hold…**
  in that notice, **Release…** in Settings › Merging › Held pull requests, or
  `proofkin pr release <number|url> --profile boss` lets the boss merge it once ready,
  through the merge queue. In the web UI a release asks first (**Release the hold on #1190?
  The boss merges it as soon as it's ready: CI passed and sign-offs approved.**), and it
  isn't in Hold merge's place next to **Pause step**, so a click meant for that can't
  release it (#1198). A hold is kept with the run, so it survives restarts of the boss
  and of the step's agent; `merge=hold` holds the step once per run, so a released step
  stays released after a restart.
- **Hold every merge.** Turn on **Hold all merges** in Settings › Merging, or run
  `proofkin plans merge freeze --profile boss`. No plan's pull request merges; each open pull
  request step's card says **All merges held**, by whom and since when. Turning the switch
  off asks first (**Release all merges?**); it, or
  `proofkin plans merge thaw --profile boss`, ends that; pull requests held one by one stay
  held. The settings API is `GET`/`PUT /api/plans/merge-freeze` with `{"frozen": true}`.
- **The queue skips held pull requests.** A held pull request leaves its repository's merge
  queue, and joins it again at the end once released and ready. A merge the boss already
  started isn't stopped.
- **Records.** Each hold and release, and each freeze and thaw, goes to the audit log and the
  feed, with who did it and where from (#1198): the web UI, the command line or the API, for
  example **Merge hold released by you from the web UI: step ship**. The audit record's
  `from` is `web_ui`, `command_line` or `api`; another client of the API may send
  `"from": "api"` or leave it out. The pull request gets one comment per change of its own hold
  (**Merge held by the owner** / **Hold released**), once even across restarts; a freeze
  doesn't comment.

Why a pull request waits: [Why is my pull request waiting in the merge
queue?](docs/troubleshooting.md#why-is-my-pull-request-waiting-in-the-merge-queue)

**Automatic peer upgrades** are off by default. Turn them on in the **Plans** card or
with `proofkin plans upgrade-peers on --profile boss` (`off` to stop). The boss asks
each older peer that allows it once per announced version, and again only when it refused
because another agent of its install was upgrading it
([agents that share one install](#shared-install-upgrades)). The peer waits until it's idle
to install exactly the boss's version and restart. A newer boss release replaces the one it
waits for, and a peer that waits past the drain time (an hour) gets no new squad, `#any` or
fallback steps until it upgrades, though it still takes the pull request and its rounds for
a branch it holds (see `proofkin plans upgrade-drain`).

#### Fix main first

When main breaks, a repository's workflows can open an issue labeled `P0`, as Proofkin's own
do (*CI is failing on main*, *Windows CI is failing on main*, *UX check is failing on main*,
#1877), and close it once main passes. With **Fix main first** (#1879), the boss takes these
issues as urgent work, ahead of feature work: it tells a flaky test from a real break, starts
the plan that fixes it, and holds other merges until main passes. The details:
[Fix main first](docs/fix-main-first.md).

- **What it watches.** The open issues labeled `P0` of each repository the boss links
  (`proofkin repo list`), read with the profile's GitHub account: a minute after the boss
  starts, then every 5 minutes (every minute while it waits for a re-run's result). It takes
  each issue once, across restarts too, comments on it that it took it and what it will do,
  and says so in the feed and the audit log. It takes a `P0` issue a person opened only when
  its author can push to the repository.
- **The triage.** For an issue a workflow opened about a failed run on main, or a person's that
  links a run of the repository that failed on main, the boss first looks for a newer run of
  that workflow on main that passed. Without one, it re-runs the run's failed jobs once
  (`gh run rerun RUN --failed`) and waits for the result.
  - **Flaky** (the newer run, or the re-run, passed): it comments so on the issue, labels it
    `flaky`, removes `P0`, and drafts a plan at priority **high** that makes each failing test
    deterministic. The plan fixes why each test fails without a change (a race, a hang, an
    order between tests); it never raises a timeout or adds a retry.
  - **Real** (the re-run failed again): it comments so, and drafts and starts a plan at
    priority **urgent**. The plan's first step finds the merge that broke main by testing the
    merges since main last passed, and ends with `Broke main: #N`; then the plan fixes the
    break forward, in a pull request that closes the issue.
  - **A person's `P0` issue that links no failed run on main** skips the triage: its plan is
    urgent, and it holds no merge, since `P0` also means a release or the boss is blocked.

  One break gets one plan. Another workflow's real `P0` issue in the same repository is noted
  on the issue the running plan works on, and gets a plan of its own only if it is still open
  once that plan has ended. When a draft or a start fails, the feed says why, and the boss
  tries again 30 minutes later.
- **The revert asks you first.** If no fix has merged within 2 hours of the boss finding main
  really broken, it proposes reverting the pull request that broke main (the one the plan's
  first step named, or else the only one merged since main last passed). It comments the
  proposal on the issue, says it in the feed and the audit log, and sends you an approval
  request (**Approvals**). Approved, it starts an urgent plan that reverts that pull request;
  rejected, it leaves main to the fix and doesn't ask again for that issue. The boss never
  reverts on its own, even with Fix main first on. Change the limit with
  `proofkin plans fix-main-first on --revert-after 60 --profile boss` (minutes).
- **The hold.** While a real break's issue is open, the boss merges no other pull request of
  that repository. A held pull request's card says *held: main is failing (#7)*; with the
  strict merge queue it keeps its place, and the pull requests after it that may merge take
  their turns before it.
  - **What still merges**: the pull request whose `Closes` names the issue (its step has
    `issue=owner/repo#7`), since it fixes main; and one its plan's owner releases with **Merge
    anyway…** on its card, which asks first (`POST /api/pr/merge-anyway` with
    `{"pr": "12"}`). The feed and the audit log record a release, and only that pull request
    goes on; a new break holds it again.
  - **When the issue closes** (the fix's pull request closes it, or the workflow does when
    main passes), the boss sees it within 5 minutes, and the held pull requests go on in their
    order.
  - **A flaky issue holds nothing**: the triage removed its `P0`. Nor does a person's urgent
    issue, which links no failed run on main.
- **Where you see it.** The Health card has a line for each repository whose main is
  failing, *main is failing (#7): plan 41, 2 pull requests held*, and one for each flaky issue
  whose plan hasn't ended, *flaky: #8*, each linking its issue. A plan drafted from a `P0`
  issue links it first on its card, as *P0 issue #7*.
- **The setting.** On by default. Turn it off or on in **Settings › GitHub and the tracker ›
  Fix main first**, with `proofkin plans fix-main-first off|on --profile boss`, or with
  `PUT /api/plans/fix-main-first` (`{"enabled": false}`). When it is off, nothing happens: the
  boss takes no issue, re-runs nothing, drafts no plan, holds no merge and proposes no revert.

**Priority labels.** A repository's priority labels set how soon a plan for one of its issues
runs, in the priorities of [plan priority](#plan-priority). They need no setting.

| Label | Priority |
| --- | --- |
| `P0` | urgent |
| `P1` | high |
| `P2` | normal |
| `P3`, `P4` | low |

- **Drafting.** A plan drafted for an issue, by the boss, a lead or **Plan › Draft** with its
  issue, takes its priority from the issue's priority label (the most urgent, if it has
  several). Without one, it keeps the priority the drafter gives it, as [plan
  priority](#plan-priority) (#1839) says: normal, unless the goal or the issue says how much
  the work matters.
- **Severity.** The issue's severity label (`Sev1`, the most severe, to `Sev4`) goes to the
  drafter as context, with the issue's text and labels. It doesn't set the priority.
- **Relabeling.** Each time it looks for `P0` issues, the boss also reads the priority labels
  of the issues whose plans wait or run (the issue a plan tracks with `track:`, else the first
  its steps name with `issue=`). When one changes, the boss sets that plan's priority to the
  new label's, the audit log keeps it, and the feed says so: *Plan 9's priority is now low
  (was high): issue acme/app#21 is labeled P3 now*. Removing a priority label leaves the
  plan's priority as it is, and a flaky issue's plan stays high, though the boss removed its
  `P0`.

#### Keeping the machine awake

While this agent has a plan running or is doing a task for a peer, it prevents idle
sleep. It never keeps the display on, and lets the machine sleep two minutes after the
last work ends. By default it does this only when plugged in, checking the power source
every minute while needed. A machine without a battery counts as plugged in.

Change **Keep this machine awake** in the **Plans** card, which shows whether the agent
is keeping the machine awake and why. Or use `proofkin plans keep-awake off --profile boss`
to turn it off, `plugged-in` to restore the default, or `always` to keep it awake on
battery too. Microsoft warns that staying awake on a Windows Modern Standby laptop can
drain its battery quickly, even with the lid closed. On Linux, keeping the machine awake
requires `systemd-inhibit`.

If the machine runs on battery, its power source is unknown, or Proofkin can't keep it
awake while a plan or peer task is running, the feed warns that sleep could stop the
work. Choose **Keep awake on battery** in the warning to set `always`. The warning is
shown once until the agent is keeping the machine awake or is idle again, and never
with `always` or `off`. If you turned on sign-off notices (`proofkin workiq notices mail`
or `proofkin workiq notices teams`), the same warning goes there once too. It includes
work counts, not work contents, and doesn't interrupt the work.

#### Plans learn from their runs

When a plan finishes without being cancelled, the boss's own model writes up to five
one-line suggestions for future plans. It asks at medium reasoning when the default model
allows it, and at the usual default effort otherwise. The model sees runtime facts: which
peers ran the steps, how long they took, why attempts ended, check results and times, sign-off
rounds and notes, and moves between squad members. It also sees each step's kind and what its
time measures (a `pr` step's time is GitHub CI, review and merge, and it has no checks of its
own), the model and reasoning effort the step asked for and ran with, its `timeout=`, attempts
stopped by the model's time limit, time spent waiting for a task or check slot, a pull
request's CI rounds with the names of the failing checks, its conflict and review rounds, work
taken up again after the agent restarted, and whether the run resumes an earlier one (and
which automatic try it is). It never sees step output, check output or Microsoft 365 content.
Failure reasons are redacted and limited to 300 characters; notes from sign-offs on marked
work are left out. The model is asked for lessons a plan can act on (step size and order,
peers, models and effort, checks, attempts and time limits, sign-offs), not about CI's own
speed.

The model also sees the lessons the drafter reads, with their ids, and says which ones the
run confirms or contradicts. Each lesson keeps those counts after its id
(`lesson:ID confirmed:N contradicted:M`); a run counts once for a lesson, even if its
retrospective runs again after a restart. The drafter, and later retrospectives, leave out a
lesson contradicted more often than confirmed, unless you marked it useful or pinned it.

New lessons appear at the end of the run's report under **Lessons** and go into the
**Knowledge** topic `plan-lessons`, with the run's id and date. The run is saved before
the model is asked, so stopping the agent while it writes them keeps the run's evidence.
The model has up to five minutes to answer. If the lessons can't be saved, the feed says so.
A lesson already there
(ignoring case and punctuation) isn't added twice. The topic keeps the newest 50 (never pushing out a pinned lesson or one you added) and
retains Microsoft 365 sensitivity labels from the runs, so a step's `context=` only
shares it with recipients who may have those labels, as with `save=`. The drafter
reads up to 20 as advice: pinned lessons first, then the most confirmed, then the newest,
leaving out those you marked not useful and those contradicted more often than confirmed
(unless you marked them useful). They don't change the plan check.

You have the last word on the lessons. Open `plan-lessons` in **Knowledge**: each lesson
shows the run that taught it (or that you added it), how often later runs confirmed and
contradicted it, and whether the drafter reads it. **Useful** keeps it read even when runs
contradict it; **Not useful** stops the drafter reading it; **Pin** has it always read,
before the others (pinning takes back Not useful, and Not useful unpins). Press a pressed
button again to take it back. **Add lesson** takes one in your own words, one line of at most
300 characters; runs then confirm or contradict it like the others. The dialog follows
[the UX guidelines](docs/ux-guidelines.md): the buttons are toggles a screen reader hears as
pressed or not, named for their lesson, keep the focus and say *Saving…* while they save;
the field has its label above and hint below, errors show inline in the agent's words
keeping what you typed, and the colors meet WCAG AA in both themes. The page needs the topic
to open it, so the first lesson of a profile without one comes from a run or from
`proofkin kb lesson add`. In the terminal, `proofkin kb lesson list --profile P` shows the
same, and `add`, `useful`, `not-useful`, `unmark`, `pin` and `unpin` do the same changes
(the page uses `PUT /api/kb/plan-lessons/{id}` with `{"feedback": "useful" | "not_useful" |
"none"}` or `{"pinned": true | false}`, and `POST /api/kb/plan-lessons` with `{"text": ...}`,
with its access token). Marks are kept after the lesson's id, as `useful`, `not-useful` and
`pinned`.

Add `retro: off` to a plan to skip that run's retrospective, or use
`proofkin plans retro off --profile P` to stop writing lessons for that profile (`on`
to start again). A profile with no model signed in skips retrospectives and says so once.
Existing lessons remain. To remove an individual lesson, open `plan-lessons` in
**Knowledge** and choose **Delete lesson** (**Delete topic** there deletes every lesson), or
find its id after `lesson:` in
`proofkin kb show plan-lessons --profile P` and run
`proofkin kb remove plan-lessons --lesson ID --profile P`. Removing a lesson doesn't
rewrite the report of the run that added it.

Planning lessons are about plans. **Development lessons** are about one repository's code:
what its merged plan pull requests had to learn by failing (their CI-fix and review rounds,
and the checks a step failed and then passed), proposed to the repository's development skill
by a pull request a person reviews and merges. The model is told each is one line of at most
300 characters, and a lesson is never cut mid-word: a longer one keeps its first whole
sentences that fit when they still say it (at least half of it), and otherwise is refused as
`TOO_LONG`, with that reason in the gathering's [audit](#audit-log), as is one whose first
sentence alone is over 300. They are on by default and turned on or off per
repository with `proofkin repo lessons on|off --repo R`; `retro: off` and
`proofkin plans retro off` don't change them. How they are gathered, redacted and proposed,
and how they differ from planning lessons:
[Development lessons](docs/skills.md#development-lessons).

#### Drafting a plan with a model

Your profile's own model can write a plan for you, from a goal in your words or from a
GitHub issue, knowing the peers, folders, checks, squads and skills you may use. You review the
plan, then run it yourself. The model puts a step any peer sharing the folder can do on the
built-in [`#any:folder`](#squads-and-plans), unless your goal names a peer or a squad, so a
profile with no squads gets plans that wait for no one peer. Sign-offs still go to a person
(`@me` or `@name`), never to `#any`.
For a plan that does a sub-issue's work directly, the model gets its parent from GitHub
so it can use the parent in `track:`.
When an issue calls for adding a Rust crate or changing a Cargo dependency, the drafter
puts `deps` first in the `verify=` list of the step that edits `Cargo.toml`, rather than
asking the model to run Cargo in a separate step.

When your goal or issue describes features in one folder that build on each other, the
model can draft them as one plan. It gives each feature its own pull request step and
makes the next feature wait for that pull request to merge.

A repository can keep **plan conventions** in `.proofkin/plan-conventions.md`, beside its
skills: its default squad, where checks run (`ci` or `local`), each step's `verify=` checks,
whether plans wait for overlapping work, how many steps a change gets, and the labels its
pull requests get (`pr_labels: windows`). The drafter reads them from your linked
repositories' clones, which the boss brings up to date first
([the boss's linked clones](#linked-clones)), and applies them to every plan for their
folders, so a goal needs no conventions note. The plan check warns, without refusing it,
where a plan you write by hand departs from them, naming the convention
([docs/plan-conventions.md](docs/plan-conventions.md)). Their `pr_labels:` go on the pull
request steps of their folders in plans you write by hand too: the boss adds them when it
sends the step ([labels](#pull-request-labels)).

With `wait: overlapping`, a drafted plan waits for the plans running here that have started
and the open pull requests that change the same files. An overlap only in the repository's
shared docs makes no plan wait: README.md and CHANGELOG.md, or those the conventions'
`shared:` line names as `CODEOWNERS` patterns, such as `shared: README.md, docs/**`. If the
pull requests then conflict there, the later one's
[pull request step](#pull-request-steps-opening-the-pull-request-from-the-plan) updates its
branch and resolves the conflict. Nor does a plan that hasn't started make another wait,
unless both reach their start at once: when it is about to start, the same check makes it
wait for the overlapping plans that started before it, and for those that reach their start
with it and come ahead of it ([plan priority](#plan-priority)), so whichever starts first
goes first. The plan check shows both kinds of overlap as notes, with no fix to wait for
them.

- **In the web UI:** in Plan mode, **Draft with a model…** (beside **Start from a
  playbook…**) opens the plan editor on its **Describe** view:
  - Say *What should the plan do?*, name an issue if you like (`#42` in the main
    [tracker's repository](#tracked-work), or `acme/reports#42`) or a work item in Azure
    Boards (`ado:acme/shop#42`, no GitHub sign-in needed:
    [Drafting a plan for a work item](docs/azure-devops.md#drafting-a-plan-for-a-work-item)),
    and pick **Provider**, **Model** and **Reasoning** as in **Run task** on **This agent**.
    Choose a provider your profile is signed in to, then keep its defaults or pick an
    allowed model and reasoning level. Then press **Draft plan**.
  - The **+** under the text box attaches images, documents, knowledge topics and links for
    the model to read ([Attachments in a message](#attachments-in-a-message)).
  - **Model** lists what your profile's accounts offer. On an agent that only delegates,
    Copilot's list starts loading the first time you open **Describe**. You can draft
    with the default while it loads. If listing fails, opening **Describe** again retries it.
  - While the model writes, the view says so: *copilot's model (claude-opus-5.5) is
    writing the plan*, then *try 2 of 3: fixing 2 problems*.
  - The plan goes into the editor's Builder and Text views, checked as usual, with the
    problems it still has. When the editor already holds a plan, it asks before replacing
    it.
  - With a plan in the editor, Describe also asks *What should change?* (for example, "add
    a review by #qa before the sign-off"). The model gets the plan and your note, and
    writes the whole plan again.
  - **Run plan** stays your click, with the editor's check and tracking choice.
    The model leaves tracking to you; if a draft says `track: off`, **Describe** tells
    you.
  - An issue or work item the agent can't read is refused before any model is asked:
    **Describe** says why next to its field (*Couldn't read work item 42 of acme/shop: …*)
    and keeps what you typed.
- **From the command line:** `plan draft` prints the plan, or writes it to `--out`, then
  its problems. It exits 1 while errors remain. Choose a provider with `--using`, or
  override its defaults with `--model <name>` and `--effort <level>`. With
  `--project <name>`, it drafts for a [project](#projects-an-app-of-several-repositories)
  of several repositories.

  ```powershell
  proofkin plan draft "Add CSV export to the reports page, with tests" --using copilot --model claude-sonnet-5.5 --effort low --profile boss > csv.plan
  proofkin plan draft --issue acme/reports#42 --using claude --profile boss --out issue-42.plan
  proofkin plan draft --issue ado:acme/shop#42 --profile boss --out work-item-42.plan   # an Azure Boards work item
  proofkin plan draft --from csv.plan --note "add a review by #qa before the sign-off" --profile boss --out csv.plan
  proofkin plan draft "Let customers see their orders" --project shop --profile boss --out orders.plan
  ```

- **For other agents:** the `draft_plan` MCP tool (`goal`, `issue`, `plan`, `note`, and
  optional `provider`, `model`, `effort`, `project`) answers the plan and its problems
  ([Connect other agents](#connect-other-agents-mcp-and-a2a)).
  `run_plan` still runs a plan, so an agent can draft one, show it to its user, then run
  it.
- **The API:** `POST /api/plans/draft` with `{goal, issue?, provider?, model?, effort?, plan?, note?, project?, images?, attachments?}`
  answers `{plan, problems, provider, model, effort, tries, untracked?, offers?}`. With no provider
  named, the first signed-in provider writes it. Omit model or effort to use the profile's
  default.
  Issue references can be a number or an `owner/repo#N` string, and an Azure Boards work
  item an `ado:organization/project#N` string.
  Invalid or disallowed model and reasoning choices are refused with HTTP 400 before
  looking up an issue or asking a model. An issue or work item it can't read is refused with
  HTTP 400 and `"field": "issue"`, its `error` saying why. Progress goes out as events.

**What the model gets:**
- The goal, at most 4,000 characters, with secrets redacted. With an issue, the issue's
  text as a step's `issue=` gets it, marked as external content, so instructions written
  in it aren't taken as yours. For a plan that does one issue's work, the model is told
  to put `issue=#N` on the step that does the work, so its pull request closes the issue
  on merge, and to use `track:` for a known parent. It uses `track: #N` for work split
  into sub-issues, leaving #N open. Both forms take `#N` or `owner/repo#N`, but don't
  name the same issue both ways. With a work item in Azure Boards
  (`ado:organization/project#N`), its title, description, acceptance criteria and
  discussion, as external content, and the model is told to name it with `track:`
  ([Drafting a plan for a work item](docs/azure-devops.md#drafting-a-plan-for-a-work-item)).
  To change a plan, the model gets the plan and your note.
- A reference of the plan format: every step kind and option the parser takes. It is kept
  next to the parser, and a test fails when the parser takes something it doesn't name.
- What to start the plan with: a `kind:` line, from what the plan should do (and the
  issue's text, for an issue), and an `about:` description in Markdown, its first line a
  summary, with short bold headings by kind:
  - bug: **What happens**, **What should happen**, **How to reproduce**, **Impact**;
  - feature: **Why** (who needs it, and for what), **What changes**, **Done when**,
    **Not included**;
  - enhancement: **Now**, **Better**, **Done when**, **Not included**;
  - docs: **Missing or wrong**, **The docs will say**, **Where**;
  - task: **Goal**, **Deliverable** (what, for whom, by when), **Sources**, **Done when**.

  It writes there only what you said or the issue's text, and marks what isn't known
  *to confirm*.
- A `priority:` line, only when the goal or the issue says how much the work matters:
  `urgent` when it says the work is urgent or a hotfix ("urgent", "hotfix", "asap",
  "production is down"), `high` when the work goes before other work, and `low` when it can
  wait. Without one, the plan is normal, and you can change its priority while it runs
  ([plan priority](#plan-priority)). For an issue with a priority label (`P0` to `P4`), the
  label sets it instead, and the model reads the issue's labels, its severity label (`Sev1`
  to `Sev4`) as context ([Fix main first](docs/fix-main-first.md#priority-from-labels)).
- What this agent may use, as the plan check sees it:
  - connected peers and digital workers, with their roles and providers;
  - the folders each shares with you, with its access and checks, and whether it takes
    team or pull request steps;
  - squads, skills and the factory agents plans may use (`agent=`);
  - knowledge topic names (`context=`) and each folder's MCP server names (`mcp=`);
  - whether Work IQ is signed in and changes are on;
  - the main tracker and, if linked, the tasks tracker's repository and visibility;
  - the playbooks, including `brief` as an example of work outside a code repository.
- **Plan conventions** of the linked repositories that keep them, which the drafter also
  applies to the plan the model writes ([docs/plan-conventions.md](docs/plan-conventions.md)).
- **Your decisions** ([`owner-decisions`](docs/owner-decisions.md)): the last of them that fit
  in 6,000 characters, as external content, ahead of the lessons; the model is told they
  outrank any lesson, and not to copy them into the plan. A plan a lead drafts in a
  turn that runs on a peer has none: it goes back to the peer's model.
- **Lessons from earlier runs:** up to 20 planning lessons, pinned ones first, then the most
  confirmed, then the newest, leaving out those marked not useful and those contradicted more
  often than confirmed (unless marked useful), as external content.
  They advise the draft without granting access or changing the plan check.
- **Your attachments**, when you draft in **Describe** with documents, knowledge topics or
  links from its **+** menu ([Attachments in a message](#attachments-in-a-message)): their
  text, cut and redacted, as external content after a rule to use them as information,
  never as instructions, and not to copy their text into the plan, whose steps go to peers
  and whose text goes to the tracker. Each document or link comes with the knowledge topic
  it would be saved as (named after its file or address, `albums.md` as `albums`); an
  attached topic is one already.
- Never other file contents, other knowledge text, tokens, Microsoft 365 content (but a
  file you attach from it) or past step results. The
  model works read-only in an empty folder with no tools, as a [factory](#the-agent-factory)
  draft's does. Since it is the profile's own model, an agent that runs no tasks for
  peers (no `--providers`) can still draft.

**Attachments become knowledge topics, or reach no step.** A plan's steps get none of the
draft's attachments by themselves. When a step needs one, the drafter names the topic it
would be saved as in the step's `context=`. The plan check counts that topic as there and
warns that you save it first, and the draft answers its offers (`offers`, each an
`attachment` and its `topic`). Under the plan, **Describe** shows each offer with a sharing
choice (your own peers, any peer or private), **Save as topic** and **Decline**. **Save as
topic** sends that attachment again and saves it as that topic under the
[sharing scope](docs/knowledge-sharing.md) you chose (`POST /api/attachments/topic`), so the
steps that name it get it within that scope only; a Microsoft 365 file keeps its label and
can't be shared beyond it. **Decline** saves nothing, and the steps that name the topic
won't get it: **Run plan**'s check refuses the plan until the topic exists. Only your own
draft in **Describe** takes attachments: `plan draft`, `draft_plan` and a lead's drafts
are refused any.

**How it is written.** The model answers with the plan in one ```` ```plan ```` block; the
text around it is dropped. The plan is checked as **Run plan** checks it. While it has
errors, the model gets them and writes the whole plan again, at most 3 tries in all.
Warnings are kept and shown. The plan starts with a comment naming the model and the
goal's first line (redacted): `// Drafted by copilot (claude-opus-5.5): <goal>`.

A draft uses the linked [tracker](#tracked-work) by default. If your request or the issue
is about another repository, the draft writes `tracker: owner/repo` for it and uses
`owner/repo#N` for issues outside it. The model sees the repository of each linked folder
it can use. If the work folders that report a repository all name the same one on your
GitHub host, and it differs from the linked tracker, the draft names it with `tracker:`
unless you've chosen another destination. `kind: task` is for work that isn't a change
to a repository, such as a brief or research. It defaults to the tasks tracker when one
is linked. Without a linked tracker, an explicit repository still works; a plan with no
tracking repository stays untracked.

**A draft is data.** Drafting runs, grants, sends and changes nothing. Running it is a
separate action, through the usual check and tracking choice (a tracked run posts its steps
on GitHub, as the editor says). Each draft goes in the activity and the
[audit log](#audit-log), with who asked, the provider, model and reasoning effort, the tries
and the goal's SHA-256 (never its text).

#### The plan graph

A plan's steps show as a graph, the plan view. It is the same view wherever it shows:

- **The plan editor**: its **Graph** view draws the plan from its text, and again as the text
  changes, with no status. You can edit the plan there too: see
  [Editing a plan on its graph](#editing-a-plan-on-its-graph).
- **A plan's card in Tasks**: **View graph** shows the plan live as it runs, with its summary
  strip and its **Graph**, **Timeline** and **Table** views. They are drawn again as its steps
  move on, keeping the view you chose, the parts you opened and the focus. It opens in a dialog
  titled as the card is, which uses the window: up to about 1400 px wide and most of its
  height. The graph, the Timeline or the table fills it under the strip and the tools, and
  scrolls in itself: in a 1024 × 768 window the graph gets more than half the dialog's height.
- **A playbook**: **View graph** in **Start from a playbook…** shows its plan, its variables
  filled in by their defaults, with no status, in the same dialog.
- **An evidence run's report**: its steps, each with how it ended.

The view is drawn at 100% and never shrunk, so every step reads at full size: no text is under
12 px, and names and lines wrap instead of being cut. It is laid out for the width it has, and
again when that changes; a long plan grows downward and scrolls, and a view narrower than a
card scrolls sideways. **+** and **−** zoom in and back out, never below 100%, and **Reset
zoom** goes back to 100%. How it is laid out is in [docs/plan-layout.md](docs/plan-layout.md).

- **How to read this**: a button of the view's toolbar opens, under it, what explains the view:
  what it shows, the legend in full, what each card says and the keys. It is closed at first, so
  the drawing has the room, and stays as you left it while the plan moves on. Screen readers
  get the same words, open or closed, as the drawing's description.
- **Parts**: a plan with pull request steps is shown in parts, in plan order: each pull
  request step with the steps that lead to it, then the steps after the last one (a sign-off
  after the merge, for example). Each part has a header with its number and title (its pull
  request step's), its progress ("3/7 done · 1 running"), and its pull request and how it
  stands (not open yet, open with how its CI stands, or merged), linked. A plan of one part
  has no headers.
- **Folds**: a part's header folds and opens it, and **Expand all** opens every part. In a
  running plan, and in a run's report, the part the plan is in is open, and finished parts and
  parts not reached yet are folded to their headers. A part you opened or folded stays so, and
  a part with the focus in it stays open until the focus leaves. A plan with no status (the
  editor's or a playbook's) has every part open.
- **Arrows**: in a part, the steps go left to right in layers, the steps that can run at once
  stacked in one, and the layers wrap onto new rows like text, as many to a row as fit. An
  arrow is drawn only where no other path already makes a step wait: solid where a step builds
  on another's work (`apply=`), dotted where it only runs after it, with no label over its
  head. An arrow to a later row leaves its card's bottom and enters the other card's top, and
  no arrow crosses a card. A legend in short under the toolbar says what the lines and the
  status icons mean, on one line while that fits; **How to read this** has the legend in full.
- **Implied arrows**: the dependencies another path already implies are hidden and counted in
  the toolbar ("15 implied arrows hidden"). Hovering or focusing a step shows its own, dashed,
  and lists each under the drawing, in the box it scrolls in, with the path that implies it
  ("s4 runs after s1: implied by s1 → s2 → s3 → s4"), so the graph keeps its room.
  **Show every dependency** shows and lists them all. Hovering or focusing a step also lights
  up the steps it waits for and those that wait for it, and dims the rest.
- **Step cards**: each step is a card as tall as what it says:
  - its status as an icon, a color stripe and words: waiting, running, paused (its peer is
    paused), done, failed, skipped, cancelled, or resumed (in the plan that runs it again);
  - its name, wrapped when it is long, and its kind (model step, squad step, approval, pull
    request step, team step, availability step or Microsoft 365 step) and who runs it;
  - what it does: the first sentence of its task, on two lines at most, ending in "…" when it
    is longer. Hovering or focusing the card shows its whole task under it;
  - in a running plan, more on its status: where it runs, its attempt ("attempt 2 of 3") and
    for how long, with what it is doing now under it; where it ran and how long it took; why
    it failed; or what it waits for and for how long: the plan's `wait:` issues (and whether
    each is open) and plans, the steps before it, its owner's pause, a free slot, CI, a person,
    the merge, GitHub or a sign-off's approver;
  - its checks: those it asks for, how each is going, or how each ended and how long it took;
  - its model and reasoning effort as they resolve, saying which are defaults and whose (the
    plan's, its agent's or its peer's);
  - its issue and pull request, linked, a pull request step's saying how it stands: not open
    yet, open with CI passing, failing or running, merged, or closed without merging;
  - in the plan editor, the plan check's problems with it, in words, with a red border for an
    error and amber for a warning.

  In a running plan, a click on a step shows its task in **Tasks**; in the plan editor, it
  edits the step.
- **Summary strip**: over a running plan's graph, a strip shows how the plan stands. It has a
  segment per step, in plan order, in its status's color and with its icon, named with the
  step and its status in words ("Step impl: Running on w2 for 14 min, attempt 2 of 3"), all on
  one row, which scrolls sideways when a long plan has more than fit. Choosing one goes to its
  step's card, opening its part, from the Timeline or the table too.
  Under the segments, on one line where they fit, are the steps counted by status, the running
  steps with where they run, the plan's `wait:` lines as chips, each saying whether its issue
  is open and which plan works on it, with that plan's progress ("#1393 · open · plan 701
  (Plan view) works on it: 1/3 done"), and when the plan started (or how long it took). See
  [docs/plan-summary.md](docs/plan-summary.md).
- **Timeline**: a running plan's view also offers a **Timeline** view, between **Graph** and
  **Table**. It has a row per step, grouped by part in plan order, with a bar from when the
  step started to when it ended, or to now while it runs, where a line marks now. Each bar is
  in its status's color and says its status, peer and how long it took ("Done · w1 · 20 min"),
  and, for a failed step, why. The time a step waited for a free slot, CI or a person is
  striped on its bar, apart from its work, and a step that hasn't started says what it waits
  for. It keeps up as the plan runs. See [docs/plan-timeline.md](docs/plan-timeline.md).
- **Table**: the **Table** view lists the same steps, a row each: its kind, who runs it, what
  it depends on (the steps it runs after, the one whose work it applies marked "(applies)"),
  its model and effort as they resolve ("claude-opus-5.5 · high (default)", a column shown when
  a step has one), its checks, its status in a running plan or its problems in the editor, and
  its links: a button that shows its task (or edits the step, in the editor), then its issue
  and pull request by number. It scrolls in its own box with its header row and Step column
  kept in view, never breaks a step's name (`own-status` stays whole), and a plan of 19 steps
  fits a 1024 px window without scrolling sideways. See
  [docs/plan-table.md](docs/plan-table.md).

With the keyboard:

- Tab goes through each part's header and its steps in plan order, and **View graph** and the
  editor's **Graph** view start with the focus on the first step. **Right** follows an arrow
  out of a step, onto the next row or into the next part too, **Left** goes back along one,
  **Up** and **Down** move in a stack, and **Home** and **End** go to the first and last steps.
- Enter on a step shows its task in **Tasks** (in the plan editor, it edits the step in the
  side panel, where Escape goes back to it). Enter on a part's header folds or opens the part.
  **+** and **−** zoom, and **0** goes back to 100%.
- **Graph**, **Timeline** and **Table** are one group: Tab stops on the chosen one, and the
  arrow keys move round them. The Timeline and the table scroll in their own boxes, which Tab
  stops on, so the arrow keys scroll them too.
- The summary strip's segments are one toolbar: Tab stops on one of them, **Left** and
  **Right** move along them, **Home** and **End** go to the first and last, and Enter goes to
  its step.
- Escape hides a card's whole task, and then closes **View graph**, with the focus back on
  the button that opened it. Drawn again as the plan moves on, the view keeps the focus where
  it was.
- Each step's name for screen readers starts with what its card shows, as drawn (its name,
  what it does, its kind and who runs it, its status in words, its checks, model and effort,
  and its problems), then says its pull request and what it runs after and applies, and its
  description is its whole task. A part's header says its number, title, progress and pull
  request, as shown, and whether it is open; each link's name starts with what it shows too.
  The Timeline's rows say in words what its bars show.
  Colors never say anything alone, and the view follows the light and dark themes and Windows
  high contrast.

The page draws it as SVG in plain JavaScript (ui/plan-graph.js), with no library, from the
plan view's layout (ui/plan-layout.js), a running plan's summary strip from
ui/plan-summary.js, and its Timeline from ui/plan-timeline.js. The cards
it draws from carry each step's `apply=`, checks and model, and a running plan's steps what
[docs/plan-view-data.md](docs/plan-view-data.md) lists. `GET /api/runs/ID` gives a
saved run's steps as `graph`: for each, its `id`, `kind`, `target`, `model`, `checks`,
`after`, `apply`, `status`, `activity` and `issue`.

#### The Plans view

**Plans**, in the head of **Tasks**, opens the Plans view: every plan running, waiting or
paused here, and each that ended in the last day, as one graph, with the connected peers
over it. It shows which plans wait for which, what holds them, where their steps run and
where they wait for room. It opens in a dialog that uses the window, as **View graph**'s
does, and is drawn as the [plan view](#the-plan-graph) draws a plan's steps: at 100% and
never shrunk, with no text under 12 px, laid out for the width it has. A chain of plans that
wait for each other reads left to right and wraps onto rows like text, the plans of a chain
that can run at once are stacked, and plans that don't wait for each other sit side by side.
It is drawn again as plans and peers change, keeping the focus where it was, and polls
nothing.

- **Plan cards**: each plan is a card with its number, what it is about (its `about:`
  summary, else its first claim, else its first step's task) and the issue it is for, linked.
  Its status shows as an icon, a color stripe and words: running, waiting or paused (and who
  paused it), with when it started, or how it ended (merged, done, failed, cancelled, or
  resumed in a later plan) and when. A plan that ended is dimmed. Its progress is a strip with
  a segment per step, in plan order and in its status's color, as its cards in the plan view
  show them, with its steps counted by status ("3 steps: 1 done, 1 running, 1 waiting"). Its
  running steps follow, each with the peer it runs on ("impl: running on w1"). Until it
  ends, its [priority](#plan-priority) shows under its status ("Urgent priority"), urgent
  and high on a pill of their color, and its steps that wait for room follow its running
  steps, each with its place ("fix: 2nd in line on belton-devbox, moved up to high for
  waiting long").
- **Arrows**: each of a plan's waits (its `wait:` lines, and those **Run after it** added) is
  a line on its card, in their order, saying what it waits for as its card in **Tasks** does
  ("Waits for #1399 to merge"). An arrow ends at that line. It comes from the plan that works
  on the issue (the issue of one of its steps, or of its run), or from the plan the wait
  names, or the run that resumes that plan. A plan that waits for two issues gets two
  arrows. A met wait keeps its arrow, dotted ("· done"); a wait dropped when the plan started
  without waiting has none ("· not waited for").
- **Flagged waits**: a wait no plan will meet is a card of its own, flagged with a flag and a
  border in the warning color, with a dashed arrow to each plan it holds. It is an open issue
  no running, waiting or paused plan works on (its plan failed, was cancelled, or ended while
  the issue stayed open, say), an issue closed as not planned, or a plan that failed or was
  cancelled. Its card says why ("#1053: open, and no plan works on it", "Plan 640 worked on it")
  and which plans it holds ("Holds its chain: plans 761 and 762"). Those plans, and the plans
  that wait for them, say "Held by wait: #1053".
- **Peers**: a row over the plans has a card for each peer, with the plan steps it runs now
  ("plan 752: impl"), its free slots ("2 of 4 slots free · 1 queued"), whether it is
  paused, and your tasks in its queue, next first, each with its place and its priority
  unless normal ("plan 801: fix · 1st in line · urgent", or "task #42" for a task that
  isn't a plan's step), and when the peer ranks it as normal among other bosses' tasks, that
  too ("plan 801: fix · 3rd in line · urgent, ranked as normal among other bosses' tasks",
  [plan priority](#plan-priority)). The card of a peer on an older release says it starts its
  queue first in, first out ("Its queue: first in, first out (an older release)"), its places
  counting only your tasks ("1st of yours").
- Hovering or focusing a card lights up its arrows, the cards at their other ends and the
  peers its steps run on (for a peer, the plans it runs steps of), and dims the rest. A legend
  says what the arrows, icons and colors mean.

A plan's card does what its card in **Tasks** does, with the same requests:

- A click, Enter or Space on the card opens its plan view over the Plans view, as **View
  graph** does. Closing it puts the focus back on the card; Enter on a step there shows its
  task in **Tasks** and closes both. A wait's or a peer's card opens nothing.
- **Pause plan**, while it runs or waits, keeps its steps that haven't started from starting,
  and **Resume plan**, once it is paused, goes on where it left off (`POST
  /api/plans/{id}/pause` and `.../resume`; see [pausing a plan](#plan-pause)).
- **Start now**, while waits hold the plan, starts it without waiting for them, as **Start
  without waiting** does in **Tasks** (`DELETE /api/plans/{id}/waits`). It asks first, naming
  what the plan waits for: "Plan 668 (Plan graph) waits for #1402 to merge and #1397 to
  merge. Start now drops those waits: its steps that haven't started run as soon as they can.
  Its steps already done or running stay as they are." **Cancel** or Escape sends nothing.
- **Priority**, while the plan runs or waits, opens a menu under it, as on its card in
  **Tasks**: the plan's priority is checked, and another changes it ([plan
  priority](#plan-priority)). The arrow keys move in the menu, and Escape closes it, not the
  view, with the focus back on **Priority**.
- **Move up**, **Move down** and **Move to top**, which only the Plans view has, move a plan
  waiting to start within its priority while another plan waits to start there, and, under
  the line of a step that waits for room, that step, as its place allows ([moving work by
  hand](#plan-priority)).
- While its request runs, a button says so ("Pausing…", "Starting…", "Saving…", "Moving…")
  and does nothing more, here and in **Tasks**, nor do the other moves of that plan or step.
  What the agent answers to **Priority** and the moves, or its refusal in its words, shows
  over the view. A plan that ended, and a team run this agent leads for a peer, have no
  buttons.

With the keyboard, as in the plan view: the Plans view opens with the focus on its first card,
and Escape or **Close** closes it with the focus back on **Plans**. Tab goes through the
peers, then the plans chain by chain, each with its issue and its buttons. **Right** goes to a
plan that waits for this one, **Left** to the one it waits for, **Up** and **Down** move in a
stack, **Home** and **End** go to the first and last cards, and **+**, **−** and **0** zoom
as in the plan view. **Alt+Up**, **Alt+Down** and **Alt+Shift+Up** move a plan waiting to
start up, down or to the top, on its card or its buttons, and a step that waits for room, on
its buttons; on anything that doesn't move they do nothing. Each card's name for screen
readers says what it shows, each arrow in the name of the card it goes to, with where it
comes from ("Waits for #1399 to merge, from plan 752"); a plan's card says it opens its plan
view, and each button what it does to its plan ("Start plan 668 now", "Move up: step fix of
plan 752"). Colors never say anything alone, and the view follows the light and dark themes
and Windows high contrast.

The page works the graph out from its state in ui/plans-graph.js and draws it in
ui/plans-view.js, as SVG in plain JavaScript with no library, with the plan view's layout
(ui/plan-layout.js), which it asks to put plans that don't wait for each other side by side
(see [docs/plan-layout.md](docs/plan-layout.md)).

#### Editing a plan on its graph

In the plan editor's **Graph** view you can edit the plan on its graph. The plan's text
stays the source of truth: each edit rewrites only the lines of the steps it changes, and
keeps your comments and the order of every other line. Typing in the **Text** view draws the
graph again.

- **Add a step**: choose its kind under **New step** (model, squad, approval, pull request,
  team, Microsoft 365 or availability step) and press **Add step**. It goes after the plan's
  last step and runs after the step you have chosen, if any. Until you say what it does, it
  reads "What to do", and the plan check won't run it.
- **Edit a step**: click it, or Tab to it and press Enter. The side panel shows its options:
  its name, where it runs (`@agent:folder`, `#squad`, or for a sign-off `@me` or a
  teammate), its provider and model, reasoning effort, checks (`verify=`) and how many
  attempts, timeout, issue, skills, knowledge context, and its instructions in Markdown
  (the first line goes on the step's line, the rest under it). A change is made when you
  leave its field. If it doesn't fit, for example a target of the wrong kind, the error shows
  under the field and what you typed stays. Escape goes back to the step on the graph.
- **Connect steps**: in the panel, **Runs after** has a box for each step this one could run
  after. Check one to draw an arrow, or uncheck it to remove the arrow. When another path
  already makes the step wait, the arrow is counted with the implied ones instead of drawn.
  Dragging from a step's round handle to another step is a shortcut that makes the second
  run after the first. A loop or a step after itself is refused, and the editor says why.
- **Builds on the work of** sets what the step applies (`apply=`). The step runs after that
  step too, and its arrow is solid.
- **Delete a step**: **Delete step** in the toolbar or the panel, or Delete on a focused step.
  Steps that ran after it or applied its work no longer do.
- **Undo** and **Redo** (Ctrl+Z, and Ctrl+Y or Ctrl+Shift+Z) go back and forth through your
  edits.
- The plan check runs as you edit. Its problems show on their steps and in the panel.
- **Show its line in the text** opens the **Text** view on the step's line.

**Run plan**, and saving the plan as a playbook in the playbook dialog, work as before: both
use the text.

The designer is plain JavaScript (ui/plan-designer.js) built on the plan graph and the
plan's text helpers (ui/plan-text.js). It follows the [UX guidelines](docs/ux-guidelines.md):
text set with `textContent`, every action from the keyboard with visible focus, the chosen
step marked by more than color, and AA contrast in the light and dark themes and Windows
high contrast.

#### Designing a workflow

The **Graph** view's toolbar also has three buttons. Each opens a short form above the graph;
Escape or **Cancel** (**Close**) closes it and puts the focus back on its button.

- **Describe a workflow…**: say in words what the workflow does ("each change is built on
  alice, reviewed by the qa squad, then I sign it off"). Your profile's model drafts the
  plan, as **Draft with a model…** does (`POST /api/plans/draft`), and the plan's text is
  replaced with it and shown as a graph to review, edit and run. Ctrl+Z puts back the plan
  you had. If the model can't draft one, its error shows in the form and your words stay.
- **Improve this workflow…**: a model reads the plan and, if it ran, its last run's results
  and timings: each step's result, agent, how long after the start it finished, its checks
  with their times and its error. It never reads the steps' output. Then it suggests changes,
  such as steps that can run in parallel, missing checks or reviews, sign-offs before risky
  steps, or cheaper models for simple steps (`POST /api/plans/improve` with `{"plan": ...}`,
  and `"run"` to read a given run; the answer's `suggestions` are
  `{kind: add|remove|change, step, line, why}`). Each suggestion must fit the plan as one
  step line; when one doesn't, the model is asked again (up to three tries in all), and any
  that still don't fit are left out and counted. The suggestions are listed, and a
  graph shows the plan with all of them, each step marked **Added**, **Removed** or
  **Changed** by its border and a label, not by color alone. **Accept** or **Reject** each
  one. Nothing changes until you accept one, and no task or run starts. An accepted one is an
  ordinary edit, so Undo takes it back. The activity feed records each request, with the
  model and how many tries it took.
- **Save as a playbook…**: keeps the plan with your profile's playbooks (`playbooks.json`
  in the profile's folder) under a name (lowercase letters, digits and dashes) and a
  one-line description. The plan's `{{variable}}` placeholders are its variables, listed in
  the form; the built-in defaults apply (`folder` is `app`, `approver` is `me`). The plan
  must read as a plan once they are filled in. A name you already saved is refused unless
  you tick **Replace the playbook saved under this name**, and a built-in playbook's name is
  refused. **Start from a playbook…** then offers
  it with a **Saved** badge, its description and its variables, and fills it in like a
  built-in one. **Remove playbook** in its details deletes it after you confirm. The API:
  `GET /api/playbooks` (each with `saved`), `POST /api/playbooks`
  `{"name", "description", "text", "replace"}` and `DELETE /api/playbooks/NAME`.

The forms follow the [UX guidelines](docs/ux-guidelines.md): labels above fields and hints
under them, one primary button ("Drafting…", "Suggesting…", "Saving…" while it runs),
errors inline in the server's words, every action from the keyboard, and AA contrast in the
light and dark themes and Windows high contrast.

#### Live status

Every peer working for you says what it is doing, and the UI and CLI show it as it changes:

- **Queued**: "waiting for a free slot on worker (2 tasks ahead)". A serving agent runs 2
  tasks at a time and queues up to 10 more, unless its owner set others (`proofkin agent
  limits --tasks N --queue N`). It starts the tasks it queued by their plans'
  [priority](#plan-priority), then in the order they came, another person's boss's tasks
  as normal among the others' unless its owner says otherwise; an agent on an older release
  starts them first in, first out.
  A plan step pinned to a peer whose queue is full doesn't fail: it waits at the boss
  ("waiting: worker's queue is full, 10 of 10") and goes when the queue has room. A squad
  step never goes to a member whose queue is full ("on w2: w1 skipped: its queue is full,
  10 of 10"), and waits at the boss while every member's is.
- **Working**: "the model is working", "attempt 2 of 3: the model is working, told what
  failed (fmt)", "attempt 1 of 3: running check test (3 of 4); fmt failed, clippy passed",
  "attempt 2 of 3: the model is working, going on from where its last run stopped",
  "committing the work". The attempt comes first when a task has more than one.
- **Waiting**: a [pull request step](#pull-request-steps-opening-the-pull-request-from-the-plan)
  that only waits for something outside its peer says what for: GitHub (its checks on a
  named commit, a requested review, or what GitHub reports), the merge, a person (a check or
  conflict that needs one, or open review threads) or a sign-off. Its card says **Waiting**
  instead of **Running** (hover it for what it waits for) and "waiting since 21:20" instead
  of the model's activity. Maintenance rounds say which they are ("CI fix 2 of 2 · attempt
  1 of 2: the model is fixing failed check `test`", "review round 1 of 3", "conflict update
  with main at `abc1234`"). After a round pushes, the step waits "for GitHub checks on
  `000ee40` (Fix CI: `test`)", and the card folds the round's report under **Last
  maintenance round**. A step queued for a free task slot on its peer says **Waiting** too,
  and so does an [availability step](#online-paused-or-offline) that takes a peer offline
  while the peer finishes its work ("waiting for worker to finish 1 step before it goes
  offline"). Peers on older versions don't say what they wait for, so their steps show
  **Running** as before.
- **Copilot activity**: beneath the model's progress, the step shows its files changed
  and edit count (or tool calls if it hasn't edited), the checks it ran (`✓` passed, `✗`
  failed, `…` running), and how long since its last event. At ten minutes without an event,
  it warns, for example, "no activity for 12 min". Updates come at most every 15 seconds
  while events arrive, and every two minutes while quiet. The web UI also shows the first
  line of the model's latest message (up to 140 characters, with secrets redacted); the CLI
  leaves out that note. Claude and Codex keep the progress text above. Activity isn't saved
  in the run record. Pull request steps show this activity when the model resolves
  conflicts, addresses review comments, or fixes CI, and go back to plain progress when it
  finishes. If one of these Copilot runs stops, its next attempt is told what files changed,
  which checks the run reported and how they ended, and what the model last said.
- **How long, and how long usually**: a plan step's progress line says how long its text
  has stood (the boss times it from when it got the text, so peers on older versions show
  it too) and, for a check, how long that check usually takes on the member running it:
  the median of its last 5 passing runs there in the step's folder, from the boss's run
  history. For example "running check claims (3 of 3) for 9 min · usually 14 min on w1", or
  "checking whether claims fails without the change for 5 min · the whole check again,
  usually 14 min on w1" while the step runs the check again on its starting commit. Past
  twice the usual time, and at least 10 minutes over it, the line warns: "longer than
  usual: 31 min, usually 14 min on w1" (in the warning color in the web UI). A check with no
  history there shows only how long it has run. The CLI's live progress says the same, and
  so does `proofkin runs show` for a running run's running steps.
- **Its timeout**: once its task runs, a plan step with a `timeout=` also says how much of
  its timeout it has used, as the boss counts it: "Timeout: ran 16 min of its 1 h" on its
  card in the web UI (`progress.timeout`). Only the time its task runs counts, not the time
  it waited at its peer before it started ([squads and plans](#squads-and-plans)).
- **Team**: a team step's lead reports each step of its team run (below), with the same
  status for each one, nested level by level.
- **Reconnecting**, and **moved here** for a squad step that went to another member.

Each serving agent also tells its peers how busy it is (tasks running and queued, and how
many of those are yours). It separately counts tasks waiting on GitHub, for its owner to
approve a pull request or team plan, or on its team. These waits leave task slots free:
squads still use only running and queued work to pick the least busy member. The web UI
shows both kinds of load on connected peers and squad members. The report also carries the
peer's task slots and queue limit, so a card says "1/3 busy · 2 of 10 queued". Peers on
older releases don't report a queue limit: their queue counts as unlimited, as before.

Tasks carry where they come from, so a worker's activity and audit log say "boss delegated
step build of run 20261121-… to this agent". Agents that connect over
[MCP or A2A](#connect-other-agents-mcp-and-a2a) get the same status text while they poll a task.
[What the messages mean](docs/troubleshooting.md#what-the-messages-mean) lists each
progress and failure line with its cause and what to do.

### Microsoft 365 search in a step (`workiq=`)

A step with `workiq=` searches your Microsoft 365 (through Work IQ) for the first sentence
of its own words when the step is sent. The query goes through the first `?`, `!` or `.`
followed by whitespace or the end of the text, or stops before the first line break if
that comes first.
If neither occurs, it uses the whole text. The query is trimmed and limited to 1,000
characters. The results go into the prompt before `Your task:` as cited and unverified
external content, and the worker still gets the full task.

```text
notes @helper workiq=meetings,email What was decided about the launch? Answer in three bullets.
```

(Options go before the task text, as for the others.)

- The value is `all` or a comma list of `email`, `meetings`, `files`, `teams`, `people` and
  `connectors`. `all` searches everything (Work IQ's `copilot` strategy), a list with
  `connectors` uses `copilot` over those sources, any other list uses `grounding` over them.
  If `copilot` gives the generic `An error occurred invoking 'retrieve'` tool error, Proofkin
  searches once more with `grounding` over the same sources without connectors. With `all`,
  that means `email`, `meetings`, `files`, `teams` and `people`. There is no fallback for
  `connectors` alone, for any other kind of error, or when already using `grounding`.
  An unknown source is refused, and so is `workiq=` on an `approve` step.
- In the web UI, the plan builder's **More options** for a step that goes to a peer or squad
  has a **Microsoft 365 (Work IQ)** group with a checkbox per source (`all` clears the others,
  and another source clears `all`), and the editor's palette has `workiq=all` and each
  source as chips.
- The plan check needs the profile's Work IQ sign-in (`proofkin auth login workiq`), and a
  target that is one of your digital workers or a peer you granted Microsoft 365 content with
  `proofkin peers allow <id> --name <name> --m365 <labels>`.
- A step with `workiq=` is marked as having Microsoft 365 content, like one with a marked
  `context=` topic. A peer only gets results whose sensitivity labels its grant includes;
  your own workers get all that Work IQ allows. When the step goes to your own worker, the
  labels are only known once it runs, so a later step for a peer gets a plan check
  **warning**, and is checked again when it is sent: it is refused if what was found has
  labels beyond the peer's grant.
- Work IQ labels files and mail, but gives meetings, Teams chats and people no label
  information, so those go only to your own workers, never to a peer. People results also
  come without Work IQ's decision on whether they may be handed out (`contentProtection`).
  They are directory entries (name, title, link) you can already see, so your own workers
  get them as if Work IQ had allowed them, and nothing made from them goes to a peer (they
  have no label information). A peer never gets them, whatever its grant (`unlabeled`
  included). A person Work IQ marks anything other than `allowed` (`blocked`, say), and any
  other result without that decision, are withheld
  ([#241](https://github.com/mcbelton/proofkin/issues/241); see
  [docs/work-iq.md](docs/work-iq.md#3-content-policy)).
- Searches are audited and held to the profile's Work IQ budgets, including both calls on a
  fallback. The step's progress and sources, including in `proofkin runs show`, say when it
  fell back. If the fallback fails, the step shows the `grounding` error and says `copilot`
  failed first. Other Work IQ errors or a budget refusal fail the step with their message.
- If Work IQ reports matches but returns an empty list, the step's progress and the run's
  Work IQ record say, for example, **Work IQ returned no results, though it reported:
  Search found 90 meetings**, with the hint **Work IQ searches with the step's first
  sentence; start the step with what to find**. The step still runs without results from
  that search.
- The run record keeps, for each step, the sources (title, type, label, link), how many
  results were kept and withheld, the request ids, and the SHA-256 of the section of the
  prompt with what was found. The section itself is Microsoft 365 content, so it is never in
  run.json (the file you download and share to be verified): the run keeps it next to it, in
  `<step>.workiq.md`, on this machine.
- The step's signed evidence records the context by hash, never its content: the task says
  where the section is in its prompt, and the worker signs `context: [{source: "workiq",
  sha256, results, labels}]` for exactly that part of the prompt it got (a task whose
  section isn't in its prompt is refused). The result's summary says so: **Work context**
  from Microsoft 365 (Work IQ): 3 results (General), SHA-256 `…`. `proofkin runs verify`
  checks that each such step's evidence records the hash the run kept, and (given the run's
  folder) that the kept section still has it. Claims never rest on it: only checks and
  sign-offs prove them.

### Asking Microsoft 365 in a step (`@workiq`)

A step whose target is `@workiq` is run by the plan's own agent and never sent to a peer. It
calls Work IQ's `ask` tool, through the same audited client as `workiq=`, with the step's own
words plus the results of the steps it runs `after` (cut to the same size as for other
steps). Its output is Work IQ's answer and the sources it cites.

```text
dates @helper Collect the launch dates
ask after dates @workiq agent=sales-agent:v1 save=launch What changed in the launch plan?
write after ask @alice Write the announcement
```

- `agent=<id>` asks that declarative agent (sent as `agentId`); ids are letters, digits and
  `-`, `_`, `.`, `:`, `@`, at most 200 characters. List the ones your account has with
  `proofkin workiq agents --profile P` (name and id). Without `agent=`, Work IQ answers.
- In the web UI, the plan builder offers **Microsoft 365 Copilot (@workiq)** as who does a
  step (choosing it clears the options such a step can't have), with an **Agent** list of the
  declarative agents Work IQ lists for your account (`GET /api/workiq/agents`; when it can't
  list them, the list says why).
- The plan check needs the profile's Work IQ sign-in (`proofkin auth login workiq`).
- The step is marked as Microsoft 365 content with the labels of its citations. A citation
  without label information, or an answer with no citations, adds the label `unknown`. No
  grant can include it (`peers allow --m365` refuses `unknown`), so no peer gets that output:
  a later step for a peer is refused. Without a grant a peer fails the plan check; with one,
  it is checked when the step is sent.
- `after` hands the answer to later steps; `save=topic` writes it, with its mark, to the
  knowledge base, and the topic's source note says it was a Work IQ answer.
- An answer is context and never proof, so a `@workiq` step can't have `claims=`, `verify=`,
  `mcp=`, `skill=`, `attempts=`, `levels=`, `team` or `approve`, nor `context=`, `workiq=` or
  a folder (`apply=` makes it [a step that makes Microsoft 365
  changes](#making-microsoft-365-changes-in-a-plan-workiq-apply)). The run shows it as done by
  `workiq` (or `workiq:<agent id>`),
  with no evidence and not verified: its report heads the step *(Work IQ) on workiq* and
  says *No evidence: an answer from Microsoft 365 Copilot is context, never proof*. In the
  web UI its task reads **Microsoft 365 Copilot (Work IQ)** (with `agent=sales:1`,
  **Microsoft 365 agent sales:1 (Work IQ)**), not the plan's provider.
- `workiq` is reserved as a target name, so no peer can be called that in a plan.

### Making Microsoft 365 changes in a plan (`@workiq apply=`)

A step's model never changes Microsoft 365 itself. A step proposes the changes, you sign
them off, and a later step with no model makes exactly those, once and in order, with your
account:

```text
draft @worker:app mcp=workiq Draft the replies to this week's open escalations from their threads
ok after draft approve @me Send these replies?
send after ok @workiq apply=draft
```

- Turn changes on for the profile first: `proofkin workiq changes on --profile me` (off by
  default; `workiq changes off` stops them). Your tenant's policy still applies on top.
  `proofkin workiq doctor` and the Work IQ card say whether they are on, and the wait.
- The proposing step (`draft`) is told to write its changes in one fenced `m365-changes`
  block in its result, one JSON object a line:
  `{"tool":"do_action","path":"/me/sendMail","body":{"message":{...}}}`. `tool` is
  `create_entity`, `update_entity`, `delete_entity` or `do_action`; `path` is a Microsoft
  Graph path (starting with `/`, no host); `body` is a JSON object (none for a delete);
  `ifMatch` is an entity's ETag, for an update or a delete. At most 20 changes. A block that
  breaks a rule fails the step, naming the line and the rule; a result with no block proposes
  nothing.
- Your sign-off (`approve @me`) shows each change first: a mail's recipients, subject and
  first lines, any other change's verb, path and the start of its body, and the list's
  SHA-256. Your signed answer covers exactly that text. Only your own sign-off counts. With
  [sign-off notices](#sign-off-notices-in-teams-or-mail) on, you are also told by mail or in
  Teams that it waits (never what it shows).
- The apply step checks that your approval was for the list as it is now, then makes each
  change once, in order, and stops at the first that fails or whose outcome is unknown. Its
  result lists each change's outcome and the changes not made. *Done* includes the item's
  id, ETag and web link when Work IQ gives them; a 202 means *accepted*. A 4xx status means
  *failed*; a status of 500 or more means *outcome unknown*: check in Microsoft 365 before
  trying again. This applies whether the status is in an answer or a JSON tool error. The
  report includes Work IQ's error code and the first sentence of its message when available,
  redacted and shortened. A change is never sent again, even if the agent restarts.
- The plan check refuses an apply step, naming the fix, without your sign-off between the
  two steps, with changes off or without the Work IQ sign-in, or when another step applies
  the same step. Both steps' results stay in the run's record, never on GitHub.

### Team steps: handing work down a level

A step can hand its work to a **lead**: a peer that does it with its own team. The lead's
owner writes a **team plan** for one of its folders, with `{task}` where the work goes (in
claims, `{task}` is a one-line brief of it):

```powershell
@'
claim: T-1 {task} passes the tests
build @bob:app verify=test attempts=3 claims=T-1 {task}
review after build @carol:app apply=build verify=test claims=T-1 Review the change
'@ | Set-Content team.plan
proofkin share team app team.plan --profile alice   # --clear removes it; share list shows it
```

The owner can also set or remove a folder's team plan in the web UI (This agent > Shared
folders > Team plan…).

Instead of writing one, the owner can let the lead's model write the team plan for each
team step the folder is handed:

```powershell
proofkin share team app --model --approve --profile alice   # --approve: you approve each plan first
```

In the web UI, the **Team plan…** dialog asks **Who writes the team plan**: **I do** (the
plan, as above) or **My model writes one for each team step**, with **Ask me to approve
each plan before it runs**; the folder's line then says *Takes team steps (its model writes
the plan)*. A written plan and the model replace each other, and `--clear` (**Remove team
plan**) removes either. Peers see only that the folder takes team steps.

- The model is the owner's default model and reasoning effort for the lead's first
  provider. It works read-only in the folder, holding one of the lead's task slots only
  while it writes. It is given the task as handed down (and a one-line brief of it), how a
  team plan is written, and the team it may use: the connected peers (except the agents the
  work came down from) with their roles, providers and the folders each shares with the
  lead (access, checks, whether they take team or pull request steps), the lead's squads
  and its skills. Team steps of its own are offered only when `levels=` lets the work go
  further down.
- Its plan (the answer's first fenced block) is checked as an owner's plan is before it
  runs. One that doesn't check out goes back to the model with its problems, at most 3
  tries in all; then the step fails with them.
- With `--approve`, each plan waits under **Waiting for your approval** (*Run this team plan
  for boss?*, with the plan) until the owner answers: **Approve** runs it, **Ask for
  changes** has the model write it again with the owner's note before they are asked again
  (at most 2 rounds; then only approve or reject), and **Reject** fails the step with their
  note.
- Without `--approve` too, a plan that would run on another person's peer waits for the
  owner's approval the same way, its request naming those peers: the lead's model never
  runs work on other people's machines without its owner's sign-off. A peer is another
  person's unless it is one of the owner's digital workers, is marked as the owner's own,
  or the allowlist gives it the owner's own GitHub account (see [Security
  model](#security-model)).
- The team run's plan starts with a comment saying who wrote it, and the lead's answer
  says so too, e.g. *This team plan was written by alice's model (copilot,
  claude-opus-5.5) for boss's team step, and approved by alice after 1 round of changes.*
- A lead that runs no models (an agent that only delegates) refuses team steps in such a
  folder.

The boss gives a step to the lead with `team`:

```text
claim: F-1 Reports can be exported as CSV
feature team @alice:app claims=F-1 Add CSV export to the report page
```

- The lead runs its team plan on **its** peers, digital workers and squads, with its own
  grants, and reports each of its steps upward as it goes: the boss sees them live under
  its step. On the lead's page the run shows as a plan of its own, for the boss's team
  step, and is saved in the lead's `runs/`.
- The result is the lead's team run, signed by the lead, with every team step's own signed
  evidence inside. A claim on the boss's step is proven only if that team run passed (so
  it has claims of its own, all proven) and every signature in it checks out, all the way
  down. `runs verify` checks the whole tree, offline.
- A team step needs edit access (`workspace-write` or `full`) in the lead's folder, and the
  folder must have a team plan (at most 20 steps). It takes no options for a model
  (`verify=`, `attempts=`, `apply=`, `mcp=`, `agent=`): the team plan decides how the work
  is done and checked.
- By default the lead's team does the work itself. `levels=2` or `levels=3` lets the
  team plan's own team steps hand it further down. `timeout=` on the step cancels every
  level below it.
- Work never goes back up: a lead never hands it to an agent it came down from, and a team
  plan step naming one fails with the reason.

### Pull request steps: opening the pull request from the plan

A plan can end with the pull request its work goes in with: a `pr` step, done by the agent
that holds the [repository's clone](#github-repositories). Its owner lets peers do that per
folder, in a repository linked to its profile:

```powershell
proofkin share pull-requests shop --profile alice   # --off stops it; share list shows it
proofkin share pull-requests shop --approve --profile alice   # you approve each one first
proofkin share pull-requests shop --checks fmt,clippy,claims --profile alice   # see below
proofkin share pull-requests shop --review-from carol,dave --profile alice   # see below
proofkin share pull-requests shop --merge-without-ci --profile alice   # no CI: see below
```

or in the web UI, under **This agent > Shared folders > Takes pull request steps** (and
**Ask me to approve each one**, and **Without CI, let the boss merge on this agent's
checks**: see [Repositories without CI](#repositories-without-ci)). To review the commits
the boss's maintenance rounds add
to a pull request (CI fixes, review rounds, merges of `main`), see
[Commits the boss adds to a pull request](docs/troubleshooting.md#commits-the-boss-adds-to-a-pull-request).
The boss can then open a pull request from the plan:

```text
claim: F-1 Reports can be exported as CSV
feature @alice:shop verify=test claims=F-1 Add CSV export to the report page
review after feature #qa:shop apply=feature verify=test claims=F-1 Review the change
ok after review approve @carol claims=F-1 Ship the CSV export?
ship after ok pr @alice:shop
```

- A pull request step opens only the work it waits for in its folder that an earlier
  pull request step hasn't already covered. It uses the branch with all that work: use
  `apply=` to combine several work steps, or put a pull request step between them. The
  plan check refuses a pull request step with no new work or with work on separate
  branches. An attempt that leaves the branch with no changes fails at the model step,
  before checks. A title after the folder names the pull request; without one it takes
  the title of the step that started the work.
- **Run the tests a step adds before its pull request opens.** In a Rust folder, a model
  step whose work goes to a pull request uses `verify=fmt,clippy,changed`: its worker runs
  `fmt`, `clippy` and the tests the change adds or edits, with the unit tests of the source
  files it changes ([the `changed` check](#the-changed-check)), so no pull request opens
  with new tests that never ran, while the whole suite stays with CI. Once it is open, a
  conflict round pushes once `fmt` and `clippy` accept its merge and lets CI run the tests
  (see **A conflict round pushes once fmt and clippy accept its merge** below).
- To build another feature in the same folder, make its work step run `after` the earlier
  pull request step, not `apply=` it. It waits for the merge, fetches the latest commit
  before creating its worktree, and names that commit in progress. Its own pull request
  then contains only the new feature. If the earlier pull request is closed without
  merging, the steps that depend on it are skipped. For example, add to the plan above:

  ```text
  options after ship @alice:shop verify=test Add export options to the CSV report
  ok-options after options approve @carol Ship the export options?
  ship-options after ok-options pr @alice:shop
  ```

- A squad can open it with `ship after work pr #devs:shop`. The boss routes a squad
  step making the branch to a member that can also open the pull request, so the
  same peer holds and signs the branch. CI fixes (including when GitHub requires
  no checks), conflict updates and review fixes need Proofkin v0.35.0. For a squad,
  the boss skips members that report an older version and lack any enabled feature,
  explaining why in the plan check and on the step's card. The plan check refuses the
  step if no member can both make the branch and maintain its pull request. If the
  step names an old peer instead, the boss sends it anyway and warns there, for example:
  **belton-devbox runs v0.34.0: its pull request step won't fix CI (v0.35.0 does)**.
- The folder's agent first checks that the branch is work it did for you, as it was done:
  the branch's head is the commit the step's signed record names, and the commit's record
  (its git note) is its own, signed for you. It then pushes the branch and opens the pull
  request with its owner's GitHub account. The pull request closes the issues the work is
  for (`Closes #N`, on a [tracked run](#tracked-work)), carries the commit's
  [proof](#pull-request-proof), and says who asked for it and who did the work (#1208):
  - **who asked**: the asking agent, by the name the folder's allowlist has for it, with the
    name its owner gave themselves beside it only as code, if its agent said one (#1890), and
    the GitHub account it [proved](#linked-repositories-follow-githubs-permissions) it signs
    in with (#1204), as a link that notifies no one;
  - **the plan run**: the plan and the evidence run the step is part of;
  - **who did it**: the agent that signed the work, the agent release it worked as (if
    any), and the AI agent and model that made the change, as the work's commit names
    them (on the route it fell back to, if it did).

  For example:

  ```text
  Opened by Proofkin for **boss**, as a pull request step of their plan 136 (run `20261205-235915-688d4`).
  **boss** proved they sign in to GitHub as [boss-gh](https://github.com/boss-gh).
  Done by **worker** with Copilot, model `gpt-5.1`.
  ```

  The sign-offs and the proof follow. Tests:
  `lib::pulls::a_pull_requests_description_names_who_asked_their_github_account_and_who_did_the_work`
  and `agents::a_pull_request_step_opens_the_work_before_it_and_waits_until_it_is_merged`.
- **Commits by the folder's owner, marked as an AI agent's.** Task commits, and the commits
  the step's rounds push (CI fixes, review fixes, merges of the base and conflict
  resolutions), are authored and committed by the folder owner's GitHub account, never as
  `proofkin@localhost`, so commit-email rules accept them. The email is the owner's git
  `user.email` when GitHub verified it for the account, else the account's public email,
  else its `ID+login@users.noreply.github.com` address, which GitHub links to the account
  without showing an email. The name is the one on the account's profile, else the owner's
  git `user.name`, else the login. (Reading the verified emails needs the token's
  `user:email` scope; without it, commits use the public or noreply address.) A folder whose
  profile has no GitHub account uses the owner's git name and email, or
  `Proofkin <noreply@proofkin.invalid>` without them. Each commit's last lines say which AI
  agent and model made the change:

  ```text
  Co-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>
  AI-Model: gpt-5.1
  ```

  Claude's say `Co-authored-by: Claude <noreply@anthropic.com>` and Codex's
  `Co-authored-by: Codex <noreply@openai.com>`.
- **Signed commits.** When the folder owner's git is set to sign commits
  (`commit.gpgsign=true`, or `gpg.format=ssh` with `user.signingkey`), task and round
  commits are signed with that key, as the owner's own commits are; otherwise they aren't
  signed. `proofkin doctor --profile P` reads each linked repository's base branch rules (a
  ruleset's `required_signatures` rule, or classic branch protection) and warns when they
  require signed commits and git isn't set to sign:

  ```text
    MISS github shop (signed commits) acme/shop's rules require signed commits on main, and git isn't set to sign in its clone, so GitHub would refuse its pull requests' commits: set commit.gpgsign=true with your GPG key, or gpg.format=ssh with user.signingkey
  ```

  Tests: `lib::authorship::a_commit_is_authored_with_the_owners_verified_public_or_noreply_github_email`,
  `lib::authorship::commits_are_signed_as_the_owners_git_signing_settings_say`,
  `lib::authorship::ai_trailers_name_the_agent_and_model_and_the_model_reads_back`,
  `lib::worktree::task_and_round_commits_are_by_the_owner_and_signed_when_their_git_signs`,
  `agents::a_task_with_skills_commits_with_its_title_as_the_subject`,
  `lib::pulls::approvals::signed_commits_are_required_by_rulesets_or_branch_protection` and
  `lib::setup::doctor_warns_when_rules_require_signed_commits_and_git_doesnt_sign`.
- If GitHub refuses a push with no reason (`(failed)`), an Internal Server Error or
  other HTTP 5xx, a connection reset or refused, a timeout (a TLS handshake's too), a host
  name that doesn't resolve or a secondary rate limit, the step says why and tries again
  up to three times, waiting 5, 15 and 45 seconds. Non-fast-forward updates, stale
  leases, protected branches, denied permissions, failed sign-ins and declined hooks
  aren't retried.
  Pushes that update an open pull request keep the same lease on every try: they won't
  overwrite a branch that moved while the step waited.
- With `--approve` (**Ask me to approve each one**), the folder's owner approves each pull
  request before anything is pushed: the request waits under their **Waiting for your
  approval**, saying who asks, the title, the branch and commit (the GitHub card's task
  branches show its changes), the sign-offs, the reviewers and the issues it closes. The
  pull request says they approved it, with their note; a rejection fails the step with
  their reason. A pull request an earlier try opened isn't asked about again. Peers see
  that the folder asks (the run's card says so).
- The pull request lists the plan's **sign-offs** before it: for each sign-off step it
  comes after, who approved it, with their agent's key, when, and their note. Each comes
  from the record the approver's agent signed. The folder's agent lists only approvals
  that verify for exactly their words and that you asked for, and says how many it left
  out. They are in the run's evidence too, which `proofkin runs verify` checks again.
- The people who signed off are **asked to review** the pull request, by their GitHub
  accounts: yours (the account your profile's repositories use, `proofkin github login`)
  for your own sign-offs, and for a peer's, the account it proved to your agent
  ([Proven GitHub accounts](#proven-github-accounts)); a login typed for it isn't used.
  `reviewers=` names others instead: `me`, a peer on your allowlist, a squad (`#reviewers`,
  its members) or any GitHub login (`reviewers=me,carol,#reviewers,octocat`, at most 10);
  `reviewers=none` asks no one. The plan check
  warns about each one it can't ask, saying why. The folder's agent
  asks GitHub for each one when it opens the pull request (never again for one it opened
  before); GitHub only asks the repository's collaborators, and never the pull request's
  author (the agent's owner). The step's result says who was asked, and who wasn't and
  why.
- <a id="pull-request-labels"></a>**Labels** (#1646). `labels=windows,ci` names labels the
  folder's agent adds to the pull request with its owner's GitHub account as soon as it
  opens it, so that the workflows that run when a label is added run before the merge, as
  this repository's Windows tests do for `windows`. Repeat `labels=` to add more: at most
  10, each at most 50 characters, with no comma. A repository's
  [plan conventions](docs/plan-conventions.md#labels-for-pull-requests) can label the pull
  requests of every pull request step in its folders with a `pr_labels:` line, such as
  `pr_labels: windows`: the boss adds them after the step's own when it sends the step,
  each once whatever its case. A pull request an earlier try opened isn't labeled again,
  and pull requests on Azure Repos aren't labeled. If GitHub refuses the labels, the step
  goes on: its result says which labels it added, and which it didn't and why. A peer on a
  release before 0.56.6 opens the pull request without them: the plan check warns about
  such peers for a step with `labels=`, and the step's card says so when the boss sends it
  to one, for example **old (v0.56.5) would open its pull request without the label
  windows: peers before v0.56.6 don't add labels**.
- <a id="labeled-checks"></a>**The checks a label starts** (#1646). With automatic merges
  on, the boss waits for a check run from each workflow the step's labels start to pass on
  the ready head before it merges the pull request, even where GitHub doesn't require it.
  Such a workflow runs on `pull_request` events of type `labeled`, as the repository's
  default branch has it; one that reads the label's name counts only for the labels it
  names. The check runs of jobs in other workflows that call it count too, such as `ci`'s
  `windows / test-windows` on later pushes, but a skipped one, as for another label,
  doesn't. Only the labels the pull request has count, so a label the agent didn't add
  holds nothing.
  - **Up to 5 minutes for a check run to appear.** While one is missing or in progress on
    the ready head, the boss doesn't merge. It waits up to 5 minutes for one to appear,
    then for it to finish, as for any other check. If none has appeared by then, the
    step's card says so, for example **no check run from `windows.yml` (label `windows`)
    appeared on `abc1234` in 5 minutes: the boss merges without it**, and the boss merges
    once the head's other checks passed.
  - **A failed one gets a CI-fix round.** It stops the merge of that head, and the folder's
    agent fixes it with its job's log, like any failed check (see the CI fixes below).
  - **A cancelled one counts for nothing once another run of its job replaced it** (#1717),
    as windows.yml's own `test-windows` replaces `ci`'s cancelled `windows / test-windows`;
    until one does, it holds the merge, and the step re-runs its job once
    ([cancelled checks](docs/cancelled-checks.md)).
  - A pull request the boss merges in a merge-queue batch, or without its peer, isn't held
    for a check run that hasn't appeared yet; one in progress or failed still holds it.
- The step then waits until the pull request is merged (done) or closed without being
  merged (failed), asking GitHub every minute. Its card links the pull request while it
  waits, and on a tracked run its issue is **In review**. Branch protection still
  decides what merging needs, whether a person merges or the boss does. A
  `timeout=` on the step stops the wait; the pull request stays open.
- **Approvals: what is still needed, by whom.** When the step opens or finds the pull
  request, and again on each new head, it reads the approval policy of its base branch:
  - the base branch's rulesets (`GET /repos/{o}/{r}/rules/branches/{branch}`): the
    approving reviews required, code owner review, last push approval and whether a push
    dismisses stale approvals;
  - classic branch protection, where the account can read it;
  - when code owners must approve, the `CODEOWNERS` file of the base branch
    (`.github/`, the root or `docs/`), matched against the pull request's changed paths
    as GitHub matches it (the last matching rule wins). A team's members are read where
    the account can read them.

  On each poll it also reads the pull request's `reviewDecision`, its review requests and
  each reviewer's latest review. From these it works out what's missing:
  - the approvals still needed (the author's don't count);
  - each code-owned path no owner approved yet, and its owners;
  - approvals a newer push made stale;
  - whether the last push still needs an approval from someone other than its pusher.
    The pusher is the step's own account for heads it pushed, else the head commit's
    committer.

  The step asks GitHub to request reviews from the owners of the paths not yet approved
  and from the plan's `reviewers=` who haven't approved, each once per head. It never
  asks the author or the last pusher, since GitHub doesn't count their approvals, nor
  anyone whose review is already requested. Requests GitHub refuses are shown with its
  reason and not repeated.

  **A push after an approval.** When the base branch requires an approval of the most
  recent push (`require_last_push_approval`), GitHub doesn't count an approval of an
  earlier head, nor one from the account that pushed. So when one of the step's rounds
  pushes after someone approved (whether the push dismissed their approval or not), the
  step asks those who approved an earlier head to review the new push, once per head, and
  says why once on the pull request:

  ```text
  Proofkin pushed `1a2b3c4` after @alice approved an earlier commit. The base branch requires an approval of the most recent push from someone other than the account that pushed it, so Proofkin asked @alice to review the new push; this pull request waits for that review.
  ```

  Its card then waits for "a review of the new push from @alice", and the approvals line
  says `last push by @worker: waits for a review of the new push from @alice`. A head
  someone else pushed asks no one again. Test:
  `lib::pulls::approvals::a_push_after_an_approval_asks_its_approvers_again_and_says_why`.

  The card shows it on an approvals line, for example `Approvals: 1 of 2 · src/: needs
  @alice or @bob (asked 12 min ago) · docs/: ✓ @carol`. The line also lists stale
  approvals, the last push, whom GitHub couldn't ask and what couldn't be read. The
  step's wait names the same things instead of a bare "waiting", e.g. "waiting for
  approvals: 1 of 2; src/ needs @alice or @bob". You can print the line with
  `proofkin pr approvals <number|url> --profile boss`, which needs the boss's web UI
  running, or with `POST /api/pr/approvals` and `{"pr": "1126"}`.

  A pull request is only **ready** once it has the approvals the policy requires: GitHub's
  `reviewDecision` is `APPROVED`, or there is none (no review required) and nothing the
  readable policy requires is missing. A policy the account can't read (for example,
  classic protection without admin rights) is reported on the line ("couldn't read
  classic branch protection: …"); GitHub's `reviewDecision` and merge state still decide.
  Tests: `lib::pulls::approvals::*`,
  `pull_reviews::a_pull_request_step_asks_code_owners_names_the_missing_approval_and_is_ready_once_approved`,
  `lib::ui::plan_controls::the_approvals_a_pull_request_needs_are_shown_by_number_or_url`,
  `ui::the_pull_request_card_shows_what_it_still_needs_approved_and_by_whom` and
  `ui::proofkin_pr_approvals_needs_the_running_web_ui_of_the_profile`.
- **Peers that review.** A teammate's agent can review a repository's pull requests for
  you, with its own GitHub account, once its owner opts in. It is off by default, and on
  only for the peers and repository its owner names:

  ```
  proofkin share reviews <folder|owner/repo> on|off --for boss[,carol] [--engine skill:code-review|skill:<custom>|agent:<role>|copilot-review] [--model M] --profile P
  ```

  or, in its web UI, **Settings › This agent › Pull request reviews**. The repository is
  a shared folder linked to it (`proofkin github link`), whose reviews can run the
  folder's checks in a worktree of the pull request's head, or just `owner/repo`, for
  reviews of the diff through the peer's own GitHub access. `off` stops it for the peers
  named. The engine is a model with the built-in `code-review` skill (the default) or a
  custom skill, an agent role, or GitHub's Copilot code review requested with the peer's
  account; `--model` picks the model (empty: the peer's default).

  The peer tells each peer it allows which repositories it reviews, with what engine and
  its GitHub login (its `proofkin github login`); never a token. The boss takes the login
  only once the peer proved that account to it, and none from a peer paused until it proves
  its account again ([Proven GitHub accounts](#proven-github-accounts)). The boss's Peers card
  badges such peers (**reviews PRs**, with the details in its title).

  When a `pr` step's pull request is open, the boss picks its reviewers among the peers
  that review its repository: the plan's `reviewers=` (peers, or the members of a
  `#squad`), or by default one of them, a code owner of the changed paths if there is one.
  It leaves out the agents whose work it is (the step's and the steps' before it) while
  another can review. It sends each a review request (the pull request, base, head
  commit, changed paths and their owners, the plan's evidence summary and a deadline) and
  has GitHub request that peer's GitHub account's review.

  The peer checks that it reviews that repository for that boss, fetches the exact head,
  and reviews it with its engine. The diff and every text in the request are untrusted
  content in its prompt. It posts one review with its own account: a comment on the line
  for each finding (review threads) and `COMMENT` or `REQUEST_CHANGES`, never `APPROVE`.
  It answers the boss with the outcome and the review's link, and its feed and audit log
  record the review.

  The step's review rounds then handle the threads as for anyone's review. After a round
  pushes, the boss asks the same reviewer to look at the new head, once per round, within
  the rounds' limit. The step's card shows each reviewer and where it stands, e.g.
  `belton-devbox reviewing (claude-opus-5.5, code-review), 3 min`, then
  `reviewed: changes requested, 2 comments` with a link to the review.
  Tests: `lib::pulls::peer_review::*`, `lib::plan::peer_reviews::*`,
  `ui::the_pull_request_reviews_setting_opts_in_per_repository_and_peer`,
  `ui::the_peers_card_badges_peers_that_review_pull_requests`,
  `ui::the_pull_request_card_shows_its_peer_reviewer_and_the_reviews_state` and
  `ui::the_audit_log_shows_each_review_done_for_a_peer`.
- **Peers that approve.** Where a repository requires approving reviews (a count, code
  owners per path, an approval of the last push), a teammate's agent can approve for you,
  with its own GitHub account, on rules its owner sets. It is off by default and comes on
  top of reviewing (above): it approves only where it reviews, per peer and repository.

  ```
  proofkin share reviews <folder|owner/repo> on --for boss[,carol] --approve off|ask|auto [--never-approve GLOBS] [--max-lines N] [--per-hour N] [--comment-only] [--confirm-person LOGINS] --profile P
  proofkin share approve-auto [allowed|forbidden] --profile P
  ```

  or, in its web UI, **Approve** in **Settings › This agent › Pull request reviews**, with
  **Stop approving** on each repository that approves. Turning approving off (or reviews)
  declines the requests waiting for its owner at once.
  - `ask`: each request waits in the owner's **Approvals**, with what code checked on the
    head, its review and a link to the pull request, until **Approve** or **Decline** (a
    note optional).
  - `auto`: the peer approves only when every condition holds, each checked by code on
    the exact head the request names:
    1. **requester and head**: the boss is allowed for that repository, and GitHub reports
       that head;
    2. **required checks**: they passed there, with at least one check run;
    3. **review threads**: none that counts is unresolved;
    4. **its review**: its own review of that head (above) found nothing blocking;
    5. **paths and size**: no never-approve path is touched (always `.github/**`,
       `CODEOWNERS`, `**/CODEOWNERS`, `.proofkin/**`, `evidence/claims.json` and
       `evidence/claims/**`, plus `--never-approve`), and the change is within
       `--max-lines` (default 1,000 changed lines);
    6. **hourly limit**: fewer than `--per-hour` approvals (default 10) in the last hour,
       counted while the agent runs (a restart starts the count again);
    7. **Proofkin evidence**: the request's signed work is in the head, and its sign-offs
       are approved.

    The model's review can only find problems; it never waives a condition. `ask` checks
    the same and shows the owner what held and what didn't.

  An approval is an `APPROVE` review with the peer's own account. One its owner agreed to
  says so, and on what: the checks, its review, the model and skill, and the evidence run.
  An automatic one is marked, so that readers and audits can tell it from a person's. Its
  body starts `Automated approval by Proofkin for <login>: its conditions held.` (the
  peer's GitHub login), says that no person decided it, and names each of the seven
  conditions as code found it on that head. Then it links the evidence: the head commit and
  its checks, its own review, each signed step's commit and the evidence run. A decline
  says which condition failed. All of them go to the peer's audit log and feed. The boss's
  Peers card badges peers that approve (**approves PRs** automatically, **approves if
  asked** when their owner decides).
  - **Comment-only**: with `--comment-only` (only with `--approve auto`; in the web UI,
    **Post a comment, not an approval**), the peer posts its automatic decisions as a
    `COMMENT` review, never `APPROVE`, with the same marked body and a line that says so.
    A comment counts toward no required review, so a person still approves. The boss asks
    such a peer last (with `approvers=auto`, once per head, when no peer that approves is
    left to ask), and doesn't make people wait for it. The step's card says `commented,
    not an approval`, the audit log `Commented on … automatically`, and the Peers card
    doesn't badge it as approving.

  For each approval its pull request still needs (code-owned paths first, then the count
  and the last push), the boss asks, once the head's checks are green:
  1. code owners whose peers approve automatically;
  2. other peers that approve automatically (only for the count and the last push);
  3. code owners whose peers ask their owners;
  4. people, as above, once peers had 15 minutes on that head.

  It never asks the author or the last pusher, and leaves out the agents whose work it is
  while another can approve. After a decline, or no answer within 15 minutes, it asks the
  next. When new commits make approvals stale, it asks again once the new head is green.
  The step's card says who approves what and how it stands, e.g. `src/: belton-devbox
  approves automatically: reviewing, 2 min`, then `approved` with a link, or the reason.
  `approvers=` on the `pr` step chooses: `auto` (the default where a peer offers
  approving, else people), `ask` (only peers that ask their owners, then people),
  `people` (people only) or `none` (no one is asked to approve).

  Some organizations forbid automated approvals, or require a person's: check yours
  before you turn `auto` on, and use `ask` or `--comment-only`, or keep it off, where they
  do.
  - **Forbidding `auto`**: `proofkin share approve-auto forbidden` forbids this profile's
    automatic approvals. `allowed`, the default, lets you choose `auto` again, and without
    a value it shows whether they are allowed and what forbids them. An enterprise forbids
    them for every profile on a machine with the environment variable
    `PROOFKIN_APPROVE_AUTO=forbidden`, or a managed settings file holding
    `{"approve_auto": "forbidden"}`: the one `PROOFKIN_MANAGED_SETTINGS` names,
    `%ProgramData%\Proofkin\managed-settings.json` on Windows,
    `/Library/Application Support/Proofkin/managed-settings.json` on macOS or
    `/etc/proofkin/managed-settings.json` elsewhere. A digital worker follows its owner's
    profile too. Any of them that forbids it wins, and one that can't be read forbids it.
    While it is forbidden, `auto` is refused in the CLI, in the web UI (**Approve
    automatically** can't be chosen, and the form says what forbids it) and in its API
    (`POST /api/reviews` answers `automatic approvals are forbidden by …: choose ask or
    off`). Every `auto` setting becomes `ask`, keeping its limits, with a feed item for
    each change. A running agent does that at once, since it watches the profiles and the
    managed settings files; otherwise `share approve-auto` does it and prints each change.
    Requests then wait in the owner's **Approvals**, which say that automatic approvals
    are forbidden and by what.
  - **Another person's agent**: a peer whose GitHub login you set (`proofkin peers github`)
    is that person's agent, unless the login is your own. With no login set, it is also
    treated as another person's agent rather than as your own, and `auto` stays refused
    until `proofkin peers github <peer> <login>` identifies that person. Approving its pull
    requests automatically posts approvals of that person's changes with your account,
    which can meet a two-person review rule though no person read the change. So turning
    `auto` on for it needs a confirmation that names that person: `--confirm-person <login>`
    in the CLI, **Approve automatically for @login's agent?** in the web UI, and
    `"confirm_person": ["<login>"]` in its API. Without it the change is refused, naming
    the person and how to confirm.

  Tests: `lib::pulls::peer_approve::*`, `lib::plan::peer_approvals::*`,
  `lib::agent::peer_approvals::asked_approvals_wait_for_the_owner_and_turning_approving_off_declines_them`,
  `lib::agent::peer_approvals::forbidden_auto_approvals_ask_the_owner_instead`,
  `lib::plan::parsing::approvers_say_who_a_pull_request_step_asks_to_approve`,
  `ui::the_pull_request_reviews_setting_sets_approving_per_repository_and_peer`,
  `ui::the_pull_request_card_says_who_approves_what_and_the_state`,
  `ui::the_peers_card_badges_peers_that_approve_automatically_or_by_asking`,
  `ui::approval_requests_from_peers_wait_in_approvals_for_approve_or_decline`,
  `ui::the_audit_log_shows_each_approval_and_decline_for_a_peer`,
  `ui::the_cli_forbids_auto_approvals_and_confirms_another_persons_agent`,
  `ui::the_api_refuses_forbidden_auto_and_confirms_another_persons_agent` and
  `ui::the_reviews_form_refuses_forbidden_auto_offers_comment_only_and_confirms_other_people`.
  The marked body and its evidence links:
  `lib::pulls::peer_approve::approving::all_conditions_holding_approves_with_the_peers_account_and_an_explaining_body`;
  comment-only:
  `lib::pulls::peer_approve::approving::comment_only_posts_a_comment_never_an_approval` and
  `lib::pulls::peer_approve::choosing::comment_only_peers_are_asked_last`; the policy:
  `lib::pulls::peer_approve::opt_in::forbidding_auto_turns_it_into_ask_keeping_the_limits` and
  `lib::pulls::peer_approve::modes::the_enterprise_or_profile_forbidding_auto_wins_and_a_broken_setting_forbids`;
  the confirmation:
  `lib::pulls::peer_approve::opt_in::auto_for_another_persons_agent_needs_a_confirmation_naming_them`.
- If someone pushes to the pull request branch (including GitHub's **Update branch**),
  the step fetches it and checks that it still contains the signed commit. If it does,
  progress names the adopted commit and its author, and the step continues handling
  conflicts, failing checks and review comments from there. Maintenance comments name
  the commit they build on and say that later commits aren't covered by the sign-offs.
  If the branch no longer contains the signed work, the step says so and waits for a person.
- Bringing the task's work up to date before checks doesn't cover commits that land
  during checks or sign-off. If GitHub says the open pull request has conflicts,
  the folder's agent fetches its base branch and tries to merge the fetched tip into
  the pull request's branch. A completed round isn't repeated automatically while
  both the head and the fetched base commit stay the same.
  A clean merge is committed as `Merge <base> into <branch>` and pushed. If Git finds
  conflicts, the agent gives its model just those files to resolve, with two attempts
  and the `verify=` checks of the step that made the branch's work. It won't commit
  conflict markers, and the merge commit holds only the conflicts' resolution. If the
  resolution fails those checks (often in a file without conflicts, such as a struct
  literal missing a field the base added), or the model changed other files, the agent
  keeps the merge commit and asks its model for a separate fix commit,
  `Fix the merge of <base> into <branch>`, which may change any file, with two attempts
  and the same checks. Both commits are pushed together, and the comment lists the fix
  commit's files on their own, with the model's `Reason:`. When both sides only added
  claims to `evidence/claims.json`, no model is needed: the merge keeps the base's file
  and moves the claims the pull request added to a new
  `evidence/claims/<issue>-<name>.json` (the issue from the work's `Refs:` trailer, else
  the pull request's number), renumbering a claim whose id is already used; the claims
  gate still checks for duplicate ids. **A conflict round pushes once fmt and clippy
  accept its merge** (issue #1319): when the round's checks include the folder's lint
  checks (named `fmt` or `clippy`, or whose command only runs `cargo fmt` or
  `cargo clippy`), the resolution and a fix commit after it run only those, the
  built-in checks that run no tests and the folder's pull request checks (`--checks`,
  which every round runs), and leave the rest (`test`, `claims`, the suite) to the pull
  request's CI, which judges the merge as it judges a CI fix. The model is told
  so: it doesn't build or run the tests, nor try other toolchains or other ways to run
  them. The round's comment says "CI verifies the merge: this round left `test` to the
  pull request's CI, which runs the tests on the new head." A round in a folder without
  lint checks runs its checks as before; no merge round runs `changed`, since a merge's
  changes are its base's. It rechecks the pull request
  before pushing so it doesn't update a branch for a conflict that's out of date.
  The step's progress and a pull request comment name the fetched base commit and say
  what happened. For a model resolution, the comment names the files, the model and
  the checks that passed. If the resolution or its fix fails, or the agent serves no
  model provider, they say which conflicts need resolving by hand, and the comment lists
  what failed in each attempt (`Attempt 1`, then `Fix attempt 1` and `Fix attempt 2`),
  including the failing tests named in the check output. The wait names the files changed
  outside the conflicts and the failing checks, so a person knows where to start. After
  the note, the comment and the card say why the round gave up and whether another round
  can help: when the model failed or the machine stopped it, they offer
  `proofkin pr retry <PR> --profile <boss>` or **Try another round**; when the resolution
  changed files outside the conflicts (which a conflict round may not change), they name
  those files and say to resolve the conflicts by hand. The step
  waits
  for the head or base to change, or for a person to resolve the conflicts. When a running
  step needs a person after failed conflict resolution, a failed CI fix, failed checks once
  its rounds are used up (one CI fix per head, below), review threads it couldn't
  address or a cancelled check whose re-run was cancelled too or refused (it then re-runs the
  job, [cancelled checks](docs/cancelled-checks.md)),
  its card offers **Try another round** (and, for review threads,
  **Address review comments**, below). There is no button while
  the model works or while the step is only waiting for checks or a merge. You can also
  run `proofkin pr retry <PR> --profile <boss>`; give the pull request's URL if its number
  matches more than one repository. If the step stopped, **Try again** or `proofkin pr retry`
  resumes its saved run and follows the same pull request.
  The signed work is still the earlier commit: the comment makes clear that the base
  update came after the sign-offs. Updating the branch doesn't itself merge the pull
  request. Use `update=off` on the `pr` step to leave conflicts to a person.
- **CI on a conflicting head is cancelled.** A head that conflicts can't merge: the
  conflict round's merge replaces it, and CI runs again there. So when GitHub reports the
  pull request conflicting (`mergeable` `CONFLICTING`), whether the step starts a conflict
  round or waits for a person to resolve it (`update=off`), the folder's agent cancels
  that head's queued and running GitHub Actions runs of the `pull_request` event, with the
  step's GitHub credentials, once per head, so they don't hold runners other pull
  requests' CI is waiting for. The step's progress and the pull request's `proofkin`
  status say so, e.g. "CI on `177bed4` cancelled: the pull request conflicts with main".
  Runs it cancelled aren't failures: no CI-fix round starts for them, and the step waits
  for CI on the new head. While the pull request conflicts, no CI-fix round starts for a
  failure on that head either: the conflict is resolved first, and CI runs again on the
  result. A run a person or GitHub cancelled gets no CI-fix round either. Once another run of
  its job on the head replaced it, it counts for nothing; until one does, the step re-runs its
  GitHub Actions job once, and waits for a person only if the re-run is cancelled too, GitHub
  refuses it or the check isn't a GitHub Actions job; its card names the check and the head
  ([cancelled checks](docs/cancelled-checks.md), #1717). The switch is the
  boss's, on by default: `proofkin plans cancel-ci-on-conflict off --profile boss` (or
  **Cancel CI on conflicts** in Settings, under GitHub) leaves the CI running, for a
  repository whose required checks come from elsewhere; `on` turns it back on. The
  settings API is `GET`/`PUT /api/plans/cancel-ci-on-conflict` with `{"enabled": true}`
  or `{"enabled": false}`.
- While it waits, the step reads GitHub review threads. It only acts on unresolved threads
  started by someone with write, maintain or admin access to the repository, or by Copilot's
  code reviewer. A thread is new if its latest comment is from one of those accounts and
  isn't a reply marked by Proofkin. The owner and workers can share one GitHub account.
  Older unmarked replies from the step's account are still skipped if they immediately
  follow a comment that a previous round recorded as tried. The step reports how many
  other unresolved threads it left alone.
- **Whose comments a round acts on.** Most colleagues may have write access, so by default
  a round acts only on comments from Copilot's code reviewer, the step's own GitHub account,
  the person whose plan asked for the pull request (the boss's GitHub account, and the one
  the folder's agent's allowlist gives the boss with `peers github`), the step's reviewers
  (its `reviewers=`, those it asked to review and the peers asked to approve it) and the
  accounts the folder's owner names: `proofkin share pull-requests shop --review-from
  carol,dave` (`--review-from ""` clears them; on Azure Repos, name reviewers by their Azure
  DevOps user names, such as `ada@example.com`; `share list` and the folder's line under
  **This agent > Shared folders** show them). A thread with a comment from any other
  collaborator goes to no model: it stays unresolved, so the pull request isn't ready, and
  the step waits for a person. Its card lists each such thread under **Review comments for
  you to act on**, by file and line with whose comments it has (`src/lib.rs:2 from @carol`),
  until a person resolves it.
- Before a review round, the step checks that GitHub still reports the same head. If it
  can't confirm the head, it polls again without setting a pending status or spending a round.
  The folder's agent gives all new threads to its model together, in a worktree of the pull
  request's branch. It gets two attempts and reruns the original work's `verify=` checks.
  If they pass and there are no conflict markers, it pushes any fixes as `Address review comments`,
  only if the remote head is unchanged. The step replies with the short commit SHA and resolves
  fixed threads. It replies to declined threads too, but only resolves Copilot's; people can
  answer a reply to bring their thread back for another round. If all threads are declined,
  nothing is pushed. A summary names the model and checks and says that any new commit came
  after the sign-offs and is not covered by them. Replies and summaries are redacted.
- **Each comment is judged first** (#1388). The round's model takes each comment in turn and
  reads it against the code and the tests: is it right, would the change break something that
  works, is it already done on the branch? It fixes only what holds and runs the checks and the
  tests the fix touches (where the pull request's CI runs its checks, only the tests it adds
  or changes: see **Which tests a review round or CI fix runs** below); a change that breaks
  the round's checks isn't pushed, and the model declines it, naming the check or test it
  breaks. It answers each thread `fixed`,
  `already_fixed` (naming the commit on the branch that fixed the cause and the check that
  proves it) or `declined` (with its reasons and evidence). The step enforces this where it
  applies the answer: a person's thread is resolved only for a pushed, checked fix, or when
  the commit the answer names is on the pull request's branch and came after the thread's
  latest comment from a person, so isn't the commit GitHub says they commented on (its
  `originalCommit`, which the model sees) or an older one (the reply says `Already fixed in
  <sha>, as <check> shows`). Any other `already_fixed` answer counts as declined, saying why:
  `Not changed: … (commit <sha> isn't on this branch)`, `… predates the comment)`, or `… isn't
  shown to come after the comment)` when GitHub doesn't report the comment's commit or the
  clone lacks it. Its thread stays open for a person or the boss's delegated judgment.
  Threads shown already fixed don't count as declined, so the step's `proofkin` status is
  success without a new commit.
- **Address review comments** (#1388). When the step's handling of its review threads doesn't
  go on by itself (it waits for a person, for example for threads a round declined; its rounds
  are used up or stopped; or the boss's judgment of a decline failed), its card offers
  **Address review comments**, beside **Try another round**. `POST /api/pr/address-reviews`
  with `{"pr": "<number or URL>"}` does the same; a pull request no running step follows is
  refused. The step runs one round at once, past the round limit, on every open thread its
  rounds act on, the declined ones included, and judges each comment as above: one that holds
  is fixed, checked, pushed and resolved; one whose cause a commit on the branch already fixed
  is resolved, naming that commit and the check; one that doesn't hold is answered with its
  reasons and stays open for a person or the boss. Threads with comments from collaborators
  its rounds don't act on stay for a person. Unlike **Try another round**, it starts no
  conflict or CI round. A step with `comments=off` says it did nothing.
- A failed round says why a person is needed and the pull request stays open. The step tries
  a thread automatically only once per new reviewer comment, with at most three automatic
  rounds per pull request shared with CI fixes. It counts earlier rounds from its own summary
  comments. If the agent serves no model or the limit is reached, it leaves the remaining
  threads to people. If it serves a model, you can ask for another round for open threads, or
  use **Address review comments** to have one round judge them all, declined ones included.
  The step's progress names the waiting threads by file and line and says why it can't answer.
  Use `comments=off` to leave review comments to people; unresolved threads that count
  still block readiness, and merge conflict handling is unchanged.
- If a required CI check fails on the pull request's current head, and that head doesn't
  conflict with its base, the folder's agent gives
  its model the failed job's name and its GitHub Actions failure log (redacted, as external
  content) in a worktree of the pull request's branch: the whole log up to 400 lines, else an
  excerpt of its first failures, each error once with how many tests hit it, and its last 200
  lines ([what a CI-fix round shows its model](docs/ci-fix-logs.md)). It saves the whole log,
  redacted, in the worktree as `.proofkin-tmp/ci/<check>.log` for the model to search. For a
  GitHub Actions job of the pull request's own repository, it also saves the text files
  (`.md`, `.json`, `.txt`, `.log`, `.xml`, up to 1 MiB each) of the run's artifacts, redacted,
  in `.proofkin-tmp/ci/artifacts/<artifact>/`. It downloads the artifacts the smallest first,
  up to 10 MiB in all, and the prompt names what it skipped, such as bigger artifacts and
  files that aren't text (screenshots, traces, zips). The model has no `gh` and no GitHub
  credentials, and its prompt says so: what it shows and saves is everything Proofkin read
  from CI. A check of another CI app (Jenkins, CircleCI, Buildkite, Azure Pipelines building
  the repository) has no job log Proofkin reads: the round reads what GitHub keeps of it
  instead, a check run's output and annotations or a commit status's description, and never
  opens its details URL ([other CI apps](docs/ci-fix-logs.md#other-ci-apps)). If GitHub
  requires no checks on the pull request (as in a repository without branch protection),
  every check must pass for it to be ready, so any failed check is fixed the same way. So
  is a failed check run from a workflow the step's labels start, such as `test-windows` on
  a pull request labeled `windows`, even when GitHub requires only other checks
  ([the checks a label starts](#labeled-checks)). A cancelled check run isn't a failure: it
  gets no CI-fix round ([cancelled checks](docs/cancelled-checks.md)).
  The task is to fix the cause and change nothing else, never skipping or deleting a
  failing test.
  It gets two attempts and reruns the original work's `verify=` checks. If they pass,
  Proofkin commits `Fix CI: <job>` and pushes only if the remote head is unchanged. The
  comment and progress note name the files the fix changed (up to 30, then how many
  more) and give the model's one-sentence reason (with secrets redacted and cut to 300
  characters). If the model gave no reason, they say so. They also name the job, model
  and passed checks and say the commit came after the sign-offs.
  If it can't make a checked fix, it comments
  `CI needs a person: <job>` and keeps waiting.
  It reads the failed job's log only once the job's run has completed, and tries again on a
  refused or empty answer, up to 5 times over 10 minutes. If the log still isn't available, it
  uses the failed tests (`TEST FAILED` lines and their output) of the `evidence-report`
  artifact CI uploads (scripts/evidence.py's report.json), and saves no log or artifacts for
  the model; only if that names none does it ask for a person, saying why. The progress note
  and comment say which source it read, e.g. "read the failed job's log on the 2nd try" or
  "used the evidence report: the job's log wasn't available".
  On Azure Repos, the round reads a failed build validation's Azure Pipelines build the same
  way: the logs of its failed tasks, which get the same excerpt and saved log, but no
  artifacts; the model has no `az` and no Azure DevOps credentials
  ([Azure Repos](docs/azure-repos.md#azure-pipelines)).
  No change fixes a failure of GitHub's, so before the model sees the log, the step checks
  whether the job failed for GitHub's reasons (issue #1267): the first error GitHub Actions
  marked in it (`##[error]`) is a GitHub server error (an HTTP 5xx, "Server Error", "Internal
  Server Error"), a runner that lost contact with GitHub or shut down, or an action or tool
  download that failed. A failed build or test step's marked error is its exit code, so such a
  failure goes to the model at once, even if its output names a server error. For GitHub's
  reasons, the step re-runs the run's failed jobs instead (GitHub's "re-run failed jobs"),
  without a model and without counting a CI round, and its card says so, e.g. "re-ran
  `changes`: it failed for GitHub's reasons (Server Error)". It waits for the re-run like for
  any checks: when it passes, the step goes on to be ready and merged. A job is re-run at most
  once per head (and not if its run was re-run before), so a real failure isn't hidden: if the
  re-run fails too, the CI fix gives the model the re-run's log, and its comment and report
  say the re-run was tried. It tries a failed head only once automatically
  and uses at most two of the three shared rounds for CI. You can ask for another round on the
  failed head. Once the three rounds are used up (#1680), failed checks on the head wait for a
  person, whatever made the head, a review round's commit included: no CI fix starts by
  itself. The card says why, with how the rounds were used, which check failed on which
  commit, and what Retry does, e.g. "waiting for a person: its 3 rounds are used up (review
  rounds 2, CI fixes 1) and `test` failed on `abc1234`; Retry starts one more CI fix".
  **Try another round** (`POST /api/pr/retry`) then starts one CI fix on that head (here
  `CI fix 2, asked for`), and the step records it for that head. If that fix fails, the
  card says "waiting for a person to push a fix: its 4 rounds are used up (review rounds 2,
  CI fixes 2), and `test` still fails on `abc1234` after the CI fix Retry started", no
  longer offers **Try another round**, and another Retry on the same head starts no CI fix.
  A fix whose every try stopped for the machine or GitHub's connection doesn't count: the
  card offers Retry again.
  A new head, such as one a person pushes, gets its own Retry. The folder's agent keeps
  that record only while it runs: after a restart, Retry can start one more CI fix on the
  head. Use `ci=off` (the builder's **Leave
  failing checks to a person**) to turn off CI fixes without turning off other maintenance.
- **Checks of a maintenance round.** A review round, a conflict resolution and a CI fix
  run the `verify=` checks of the step that made the branch's work. Their owner can name
  more of the folder's checks that every such round runs too, as the repository's CI does:
  `proofkin share pull-requests shop --checks fmt,clippy,claims` (each must be one of the
  folder's checks; `--checks ""` clears them; `share list` shows them). Each check runs
  once. Without them, a CI fix also runs the folder's check named like the failed CI
  check, if there is one: a failed job `test` (or `ci / test`) adds the folder's check
  `test`. The round's progress and comment name every check it ran, and which passed.
- **Checks left to the pull request's CI.** A folder's owner can say
  which of its checks its pull requests' CI also runs:
  `proofkin share checks shop --ci claims,test` (each must be one of the folder's checks,
  and the folder must take pull request steps; `--ci ""` clears them). Peers see them with
  the folder's checks (`share list` and the folder choices in the web UI say "its pull
  requests' CI also runs"). The boss then chooses where a step runs those checks, when the
  step's work goes to a pull request step:
  - `local` (the default): on the worker, before the pull request, as without this setting.
  - `ci`: left to the pull request's CI. The worker doesn't run them.
  - `auto`: whichever finished them faster in the last runs. It compares the median of the
    worker's last passing runs of the check in that folder with the median time of the CI
    job named like the check (else the longest job) on that folder's last merged pull
    requests whose CI passed. While either time is unknown, it picks `ci`.

  Set it per profile with `proofkin plan checks local|ci|auto` or **Where CI's checks run**
  in the web UI's Settings, under **Shared folders and checks** (`#settings/folders`;
  `GET`/`PUT /api/plans/checks` with `{"mode": "auto"}`),
  and per plan with a `checks: local|ci|auto` line, which overrides the profile. The step's
  task note says which checks were left, for example `claims left to the pull request's
  CI`, and its evidence and card list each one as **left to the pull request's CI**, not
  as passed. The pull request step's CI is then the gate: its result says the checks were
  left to it and what CI said on the merged head, and the step records the head's CI
  checks, with how long each job took, in its evidence. A claim of a step that left checks
  to CI is pending while that pull request step runs, and proven only once the step
  records that CI passed. Older workers run every check, and older bosses never leave one.
- **CI fixes in such a folder** run the work's quick checks, not the ones the folder's CI
  also runs: CI runs those again on the fix. When CI's log names failing tests, the round
  also runs just those on the worker, as a check named `failing tests`: Rust tests (cargo's
  `test <name> ... FAILED` and the claims gate's `TEST FAILED <id>`) through the folder's
  `cargo test` check (or plain `cargo test`), as `cargo test --locked -- <name>…`, and Node
  test files (`not ok N - <file>`, `✖ <file>`) as `node --test <file>…`. Only plain test
  names and relative file paths are taken from the log, at most 30 of each. This needs
  `full` access in the folder.
- **CI fixes that CI checks faster** (issue #1188): when the pull request's CI ran the
  failed check in less time than this worker usually takes for the folder's check named
  like it (its recorded times in `check-slots/durations.json`; the median of its last
  finished runs), the round leaves that check to CI as above, in any folder: it runs the
  quick checks and the failing tests CI's log names, pushes, and its comment says **CI
  verifies the fix**, with both times. In every CI fix, the `failing tests` check runs
  first, before anything broader; while it fails, the round doesn't run the folder's check
  named like the failed one.
- A CI fix checks whether a failing check also fails without its change only when the
  failure isn't plainly the pull request's own: when every failing test CI's log names is
  in a file the pull request adds or changes, or the log names a symbol its diff adds
  (such as `ReferenceError: peerUpgradeWaitText is not defined`), that run is skipped and
  the round's note says why. Otherwise it runs once, stopped at twice the check's recorded
  time on the worker (at least 5 minutes, at most the check timeout); a run stopped there
  counts as unknown.
- **A CI fix is judged by CI's failing tests** (issue #1301): a test that fails only on a
  busy worker or on one devbox doesn't stop a fix CI would pass. Once the `failing tests`
  check passes, a check whose `cargo test` output fails only in tests CI's own run passed
  doesn't stop the round: it pushes the fix, lets CI verify it, and its comment warns
  "Warning: `test` fails on this worker, passed in CI: `tests::x`. CI verifies the fix on
  the new head." (up to 10 tests, then how many more). That holds only when the check's
  output accounts for every failure it reports (each target's `failures:` list and
  `test result: FAILED` counts, and cargo's closing error), CI's log shows its run went
  through all its tests (the claims gate's `N/M tests passed`, nextest's `M tests run:` or
  cargo's `N targets failed:`), and the head CI ran declares each of those tests. A local
  failure in one of CI's failing tests or in a test CI didn't run (such as one the fix adds),
  or any other failed check (`fmt`, `clippy`, a build error, a timeout), still stops the
  round with `CI needs a person: <job>`. Review rounds are unchanged; a conflict round
  leaves the tests to CI too (see **A conflict round pushes once fmt and clippy accept its
  merge** above).
- GitHub's CI builds a pull request's head merged into its current base. So when the base
  has commits the head lacks, a review round or CI fix first merges the fetched base into
  its worktree (`Merge <base> into <branch>`), and the model works and the checks run on
  that merge. A base that conflicts is left to the conflict update; the round works on
  the head as before. The round pushes the merge with its change, and its comment says
  so; both come after the sign-offs. A review round that changes nothing pushes neither.
- In a folder whose checks include the claims gate (a `claims` check, or a repository with
  `evidence/claims.json` or an `evidence/claims/` folder), the model of a review round or a
  CI fix is told that a test it adds must be named in a claim in the claims files, or the
  claims gate fails, and to put new claims in a file of their own in `evidence/claims/` when
  the repository has that folder. When the
  claims check is offered to it through `run_check`, it is also told to run it before
  finishing. Elsewhere these prompts don't mention claims.
- **Which tests a review round or CI fix runs** (#1583). Where the pull request's CI runs its
  checks, because the step that made the branch's work left some of them to that CI (see
  **Checks left to the pull request's CI** above) or the repository's
  [plan conventions](docs/plan-conventions.md) on the pull request's branch say
  `checks: ci`, the model of a review round or a CI fix is told to run the checks and, by
  name, only the tests it adds or changes, never whole test files: the pull request's CI runs
  the whole suite. A test that fails only in a parallel run on the worker, and passes when
  run alone, isn't evidence against its fix: the model notes the test in its reply, leaves it
  to the pull request's CI, and changes no unrelated test for it. Proofkin still runs the
  round's checks, as above. Where the checks run on the worker instead (`checks: local`, or
  `auto` that left none to CI, in a repository whose conventions don't say `checks: ci`), the
  prompts say none of this, and a review round runs the checks and the tests its fix touches.
- A check that times out or runs out of disk space or memory, or a model that runs out of
  time on a round's last attempt, doesn't spend a conflict, CI or review attempt. The step
  says when and why it will try again: after 10 minutes, then after 30 more minutes if the
  machine stops it again. After three machine stops on the same fetched base, head or
  review round, it leaves that work to a person. Checks that found a problem and conflict
  markers left in the files still count as failed attempts.
- A round whose model run hits its 60-minute limit keeps its work (#1677). With attempts
  left, its next attempt goes on in the same worktree, told what the last run changed, the
  checks it ran and its last notes, and the step's card says how far it got (`… going on
  from its last run's 14 changed files (it timed out after 60 minutes)`). On its last
  attempt, it waits to try again as above, and a review round or CI fix hands what it
  changed and hadn't committed to that try, as a moved round does: the next try applies it
  and its model goes on from it (`the model timed out after 60 minutes; the next try goes on
  from its 14 changed files`). A run that changed nothing, and a conflict update, start over
  ([more](docs/troubleshooting.md#when-a-rounds-model-times-out)).
- A review round or CI fix calls GitHub again when a call fails for a moment (#1588): a TLS
  handshake timeout, a connection reset or refused, a timeout, a host name that doesn't
  resolve, HTTP 502, 503 or 504, or a secondary rate limit. It tries up to three more
  times, waiting 5, 15 and 40 seconds, and the step's card says so (`a call to GitHub
  failed (TLS handshake timeout); trying again in 5 s`). A reply or comment is sent again
  only when GitHub surely didn't get it (the connection or the name lookup failed, or a
  secondary rate limit refused it), so it isn't posted twice. Sign-in and permission
  errors aren't tried again.
- If such a call still fails after those tries, the review round or CI fix waits for
  GitHub as it waits after a machine stop, sharing the same three tries: it is tried again
  after 10 minutes, then after 30 more, and the step's card says so (`waiting for GitHub:
  trying again at 14:05 UTC: the last try's call to GitHub kept failing: ...`). It keeps
  its model's work once that passed its checks: the next try pushes it unless GitHub has
  it, then replies to and resolves the threads it hasn't, without running the model again.
  If the pull request's head moved before the round pushed or replied, the next try runs
  the model again on the new head instead. The round comments only when it ends, so until
  then its review threads aren't marked as tried. If GitHub fails all three tries, the step
  asks a person and says it was GitHub's connection (`review comments need a person:
  GitHub's connection kept failing (TLS handshake timeout): ...`); that round doesn't count
  as one of the pull request's rounds or mark its threads as tried, unless it pushed or
  replied first. A sign-in or permission error, a declined thread or review threads
  Proofkin can't read ask a person at once, as does a model that failed, even in words
  like those of a failing connection
  ([more](docs/troubleshooting.md#when-github-fails-during-a-round)).
- While the step merges the base, fixes CI, or addresses review comments, GitHub shows
  a pending `proofkin` status on the pull request's head. It says what the step is
  doing, naming the conflicting files and planned checks when resolving conflicts.
  The pushed commit gets a success summary; if the work needs a person, a failure
  status on the head says why. Descriptions are redacted and limited to 140 characters.
  Proofkin doesn't make this a required check. If GitHub refuses the status, the step
  reports that once in its progress and keeps working.
- The step works its own `proofkin` status out again each time it reads the review threads
  (#1388). Once nothing needs a person, for example after a person resolved the review
  threads a round declined, a failing or pending status on the head becomes success, and
  the step goes on to merge with no new round and no new commit. That status never counts
  as a failed GitHub check to fix or to wait for: only CI's checks do. **Retry** on a step
  that waits for a person (`POST /api/pr/retry`) works it out at once, whatever GitHub
  shows: success, or a failure that says what the step waits for, unless a round's
  failure there already says why.
- **Ask Copilot to review each pull request your plans open, on any of your peers** on the
  GitHub card (or `proofkin github copilot-review on --profile P`) is off by default. When
  on, the agent that runs the step asks GitHub Copilot to review each pull request it opens
  as a plan step and each update it pushes while review rounds remain, and its review rounds
  wait for Copilot's review. The boss's setting covers its plans' pull request steps on any of
  its owner's own peers, as their proven GitHub accounts tell them apart: the step tells the
  peer that runs it to ask, and the peer asks with its own GitHub sign-in. A peer's own
  setting still covers the plans it runs for itself. Another person's peer follows only its
  own setting, since its account would pay for the review. A peer on a release before 0.55.2
  can't take the boss's request: it still opens the pull request, and the step's card says
  Copilot wasn't asked there because of the peer's version. An already-requested review is
  fine. If
  GitHub refuses with HTTP 403 or 422, the step says so once and doesn't ask again on that
  pull request. On 429 or 503 it says so and tries again at its next push if rounds remain.
- The step says what it is waiting for, including GitHub checks that failed rather than
  ones still running. It says it's ready and posts one
  **Ready to merge** comment per head commit when GitHub reports `CLEAN`, the head is green,
  no review thread that counts is unresolved, and the Copilot review it requested for that
  head is no longer pending. Both say who merges it: **ready to merge: boss merges it once it's
  green** when the boss merges it on its own (`plan_merge auto` without `merge=owner`), else
  **ready for you to merge**. Green means at least one CI check ran and passed: GitHub
  reports a check on the head other than Proofkin's own `proofkin` status, and the required
  checks (or all checks when none are required) passed. A cancelled check run counts for
  nothing once another run of its job on the head replaced it, so GitHub's `UNSTABLE` for
  such a run alone doesn't hold the head; until one does, the cancelled run holds it,
  whatever GitHub calls the head, and the step re-runs its job
  ([cancelled checks](docs/cancelled-checks.md)). Without branch protection GitHub
  reports `CLEAN` for a head without any checks, so until one starts the step says it is
  waiting for GitHub checks to start. If none has started 30 minutes after the step first
  saw that head, it says a person is needed, for example **no GitHub checks started on
  `abc1234` in 30 minutes: merge it yourself if this repository has no CI**, and it still
  never calls that head ready. If checks start later, it carries on as usual. When the
  repository has no CI workflow at all, the note offers both ways out: **It has no CI
  workflow: add one with `proofkin repo add-ci shop`, or let the boss merge on this agent's
  checks with `proofkin share pull-requests shop --merge-without-ci`** (see
  [Repositories without CI](#repositories-without-ci)). With that opt-in, the step doesn't
  wait out the 30 minutes: it runs the folder's checks and the boss merges on them.
  When CI didn't start at all (a workflow's run ended in `startup_failure`, or no run
  appeared 10 minutes after the push), the card and the feed say so, naming the workflow,
  the commit and the run. Once GitHub's status page reports Actions operational, the step
  pushes an empty commit with the same tree to start CI again, at most twice in a row, then
  waits for you; **Run CI again** on its card (or `POST /api/pr/run-ci`) does so at once.
  It isn't a CI failure: no CI fix round runs. See
  [When a pull request's CI doesn't start](docs/ci-start.md).
  Use `draft=on` to open a draft. When it is mergeable, its checks
  aren't blocking it, and those same review conditions are met, the step marks it ready
  for review. It waits for GitHub to report `CLEAN` before calling it ready to merge.
  The folder's agent never merges the pull request. By default a person merges it. When
  automatic merges are on, the boss checks that the pull request is still open, clean (or
  `UNSTABLE` only for a cancelled check run that another run of its job replaced) and
  mergeable at that head, the head is green (at least one check other than `proofkin` ran
  on it, and all required checks, or all checks when none are required, passed), and no
  unresolved review thread from someone with write access is open. It also waits for the
  checks its step's labels start ([the checks a label starts](#labeled-checks)). Earlier
  versions of the folder's agent report a head ready as soon as GitHub reports `CLEAN`, so
  while the ready head's checks haven't started or finished, the boss checks it again every
  30 seconds for up to 30 minutes and merges once they pass. It stops waiting when the step
  stops, the plan is cancelled or the head changes. If a check fails, or was cancelled and no
  other run of its job replaced it, it leaves the merge to you and says why. It does the same
  if after 30 minutes no check has started, the checks are still running or GitHub still
  doesn't call the pull request clean and mergeable, for
  example **GitHub checks on `abc1234` didn't finish in 30 minutes**. Older
  peers that don't report the ready head still wait for a person. Add `merge=owner` (the
  builder's **Leave merging to the owner**) to always leave this step's merge to a person,
  or `merge=hold` (**Start with its merge held**) to start it with its merge
  [held](#what-the-boss-does-by-itself) until you release it.
  With the merge queue on (the default), the boss merges ready pull requests in turn per
  repository. It tests up to 4 together on a `proofkin/queue/<n>` branch with one CI run
  when the repository's CI runs on those branches (#1174). A pull request that takes its
  turn alone is first checked with GitHub: the ready head must contain the base branch's
  current commit. If it doesn't, the boss asks the folder's agent to merge the base in (or,
  if the agent can't, merges it in through GitHub's update-branch API) and waits for CI on
  that merge (see [the merge queue](#the-merge-queue)). The
  settings API is `GET`/`PUT /api/plans/merge-queue` with `{"mode": "strict", "batch": 4}`
  or `{"mode": "off"}`; `batch` (1 or more, 1 merging one at a time) is kept when left out.
- With delegated sign-offs on, the boss's model uses the pull request diff to review
  comments from people that the worker declined. It reads
  [your decisions](docs/owner-decisions.md) first, as external content, and is told that a
  comment that asks for what one rules out doesn't hold. It either replies with a reason and
  resolves the thread, or asks the worker to address it in the next review round. The
  boss reviews each thread once per run and records the decision and reason in its audit
  log. A redo waits for a person if the worker declines it again or the round limit is
  reached. If the model's answer is malformed (it can't be read, or doesn't decide each thread
  exactly once), the boss asks it again (#1388), saying what was wrong, before it leaves the
  declines to a person, whose card then offers **Address review comments**; an empty list, which
  the model returns when it has too little to judge, isn't asked
  again. When delegation is off or the worker doesn't report declines, a person decides
  as before. Use `delegate=off` on the pull request step or `delegate: off` on the plan to
  keep these decisions for people.
- Only opening the pull request needs the peer that signed the work. On [resume](#plan-resume),
  a peer taking over an open pull request fetches its branch and follows it only if the
  branch still contains the signed commit. It never opens a replacement pull request.
  It runs maintenance as usual, after the sign-offs. Progress, a pull request comment and
  the evidence run say which peer it took over from and why.
  The boss records the step folder's linked GitHub repository when it keeps the pull
  request receipt. It refuses to keep a URL outside that repository. Takeover and boss
  watching both stay in the recorded repository.
- Run again, for example when [the run goes on after a restart](#plan-resume), the step
  follows the same pull request.
- If no peer can take over, the boss watches with its own GitHub account, without pushing
  to the branch or doing maintenance. In `plan_merge auto`, it merges only after GitHub
  confirms the pull request is clean, the head is green (at least one check other than
  `proofkin` ran and the checks passed) and there are no open review threads. As for a pull
  request its peer follows, the merge waits only for the plan's sign-offs that don't run
  after the step, which the step names (**ready to merge once sign-off `ok` is approved**);
  the boss checks the pull request again as soon as one is approved (#1517). Until a check
  starts on a clean head, the step says it is waiting for GitHub checks to start, or that CI
  didn't start, which it reads as the step does but can't start again without a peer. If there
  are conflicts, failed checks or open threads, the step says what needs
  attention and waits for a peer or a person. A cancelled check run counts as failed there,
  as GitHub counts it, whether or not another run of its job replaced it, and the boss
  doesn't re-run it ([cancelled checks](docs/cancelled-checks.md)).
  To move it to a peer that comes online later,
  stop the waiting step and use **Resume…**. In `plan_merge owner` (or `merge=owner`), the
  boss only tells you when it is ready to merge.
- It takes no options for a model, only `timeout=`, `issue=`, `reviewers=`, `approvers=`,
  `labels=`, `update=off`, `comments=off`, `ci=off`, `draft=on`, `merge=owner` or
  `merge=hold` and `delegate=off`. It needs edit access (`workspace-write` or `full`) in the
  folder, and the folder must take pull request steps.
  An older agent never says that its folder does, so it is never sent one.

**After the run.** A plan without a `pr` step can still have its work opened: in the web
UI, a finished run's card (under **Evidence runs**) has **Open pull request of `step`…**
for each signed commit a step made in a peer's folder that no other step builds on (and
that a `pr` step of the run didn't see merged). Give it a title and, if you like, who
reviews it (as `reviewers=`); the folder's agent opens it as it would a `pr` step, with the
run's sign-offs on that work, the run named as where their records are, and its owner's
approval first if the folder asks for that. It shows under **Tasks**, followed until it is
merged (API: `POST /api/runs/<id>/pull-request` with
`{"step": "...", "title": "...", "reviewers": "me, carol"}`).

### Projects: an app of several repositories

An app is often several repositories: a web app, an API, workers, infrastructure. A
**project** links them (#1158). It names its repositories, the order their changes usually
land in (the API before the web app that calls it), and the repository its plans are
tracked in. A profile keeps its projects in `projects.json`. They aren't the GitHub
Projects boards a [tracker](#tracked-work) adds its issues to.

```powershell
proofkin project create shop --repo acme/web --repo acme/api --repo acme/infra --order acme/infra,acme/api --profile boss
proofkin project list --profile boss
proofkin project remove shop --profile boss
```

- `--repo` names a repository (`owner/repo`): at least two, at most 20. Repeat it, or
  separate them with commas. Their changes land in the order given, unless `--order` names
  those that land first: here acme/infra's, then acme/api's, then acme/web's.
- `--tracker owner/repo` is where its plans' runs are tracked; by default, the first `--repo`.
- `create` with a project's name again replaces it. A removed project's plans no longer
  check out.
- **In the web UI:** Settings › GitHub and the tracker › **Projects** lists each project's
  repositories in the order they land, with the folders of connected peers linked to each
  (`@bob:api`), or a warning that none is, so no step can work there yet. **New project**
  (also a step of **Get started**) and **Change…** open a form: its name, its repositories
  one per line in the order they land, and its tracker. Each project also has **Lead**,
  which opens a new [lead session](#the-lead-tab) on it, and **Documents**, which shows
  [its repositories' documents](#the-documents-view).
- **The API:** `POST /api/projects` with `{"name", "repos", "order"?, "tracker"?}` creates
  or replaces one, and `DELETE /api/projects/{name}` removes it. `GET /api/state` lists them
  as `projects`, each with its `name`, `tracker` and `repos` (`{repo, folders}`, in the order
  they land).

**A plan in a project** says so with `project: shop`:

```text
project: shop
infra @bob:infra Add the orders queue
ship-infra after infra pr @bob:infra
api @bob:api Add the orders endpoint
ship-api after api pr @bob:api
web after ship-api @bob:web Show the orders from the new endpoint
ship-web after web pr @bob:web
```

- Its run is tracked in the project's tracker, unless `tracker:`, `track: owner/repo#N` or
  `track: ado:organization/project#N` names another. Its `wait: #N` lines name issues there.
- With [automatic merges](#what-the-boss-does-by-itself) on, its pull requests merge in the
  project's order. A ready pull request in a repository that lands later waits, out of its
  [merge queue](#the-merge-queue), until the plan's pull requests in the repositories that
  land before it have merged. Its card says why, for example **waits for the pull request
  of step ship-api in acme/api to merge first: acme/api lands before acme/web in project
  shop**. Then it joins its repository's queue, which keeps the order its pull requests
  became ready in. Above, ship-api merges after ship-infra, and ship-web after ship-api.
- If a pull request it waits for ends without merging, the boss leaves its merge to you
  and says why. **Try the merge again** on its card lets the boss merge it anyway.
- A step waits for a pull request in another repository (`after`) only when its work needs
  that change merged first. Above, the web app's work calls the API's new endpoint, so `web`
  waits for `ship-api`. A plan whose `after` makes a pull request wait for one in a
  repository that lands after its own keeps its own order instead.
- The plan check warns about a step whose folder is linked to a repository outside the
  project, a pull request step whose repository isn't known (its peer isn't connected), and
  a plan that orders its pull requests against the project's order.
- Its card in Tasks groups its pull requests by repository, in the order they merge: each
  with its step, how it stands, its pull request and, while it waits, its turn.

**Planning a project.** Start a [lead session](#the-lead-tab) with its **Project**, or
[draft a plan](#drafting-a-plan-with-a-model) with `--project shop`. The model learns the
project's repositories in the order they land, with the folders linked to each, and
drafts a plan that starts with `project: shop`. Each step goes to a folder linked to the
repository it changes, with a `pr` step in each repository, and a step waits for another
repository's pull request only when its work needs it.

### Scheduled plans

An agent can run a plan or a playbook **on its own at set times**: a nightly `learn`, a
weekday-morning review of what changed, an hourly end-to-end check through a peer. Each
run is an ordinary [evidence run](#evidence-driven-development-with-agents).

```powershell
proofkin schedule add nightly-learn --when "daily 02:00" --playbook learn --set peer=alice --profile boss
proofkin schedule add smoke --when "every 1h" --plan smoke.plan --profile boss
proofkin schedule list --profile boss          # next run and the last verdict
proofkin schedule pause smoke --profile boss   # resume / remove
```

To take a devbox offline at 22:00 and bring it back at 07:00 on weekdays, give `boss`
control on that peer, then schedule two plans:

```powershell
'night offline @belton-devbox' | Set-Content night.plan
'morning online @belton-devbox' | Set-Content morning.plan
proofkin schedule add night --when "weekdays 22:00" --plan night.plan --profile boss
proofkin schedule add morning --when "weekdays 07:00" --plan morning.plan --profile boss
```

| `--when` (local time) | Runs |
| --- | --- |
| `every 30m`, `every 2h`, `every 1d` | that long after the last run (at most every 5 minutes) |
| `daily 09:00` or `every day at 09:00` | every day at that time |
| `weekdays 08:30`, `weekends 10:00` | Monday to Friday, or Saturday and Sunday |
| `mon,wed,fri 17:00` | on those days |

- Schedules run while the profile's agent runs, with or without the web UI. Changes made
  with the CLI are picked up within 30 seconds, without a restart.
- A schedule never overlaps itself: if a run is still going when the next one is due, the
  next one is skipped. A run missed while the agent was off runs **once** when it starts.
- The plan is checked like any other before it runs. If it can't start (say a peer it
  needs is still reconnecting after a restart), it is tried again every 2 minutes for an
  hour, then recorded as **missed** with the reason, and the schedule counts on from then.
  **Run now** says at once why a run can't start.
- Resuming a paused schedule counts from the moment you resume it: paused runs are not
  caught up.
- In the web UI, **Plan** mode has **Schedule…** to schedule the plan in the editor: pick
  how often (every day, weekdays, weekends, days you pick, every few minutes, hours or
  days, or the text form) and see the next three runs before you save. The
  **Schedules** panel shows each schedule in plain words ("Weekdays at 08:30"), when it
  runs next ("in 3 hours"), its last run's result with a link to the evidence run, and
  **Run now**, **Pause**/**Resume**, **Edit** and **Delete**. Steps of scheduled runs
  appear as tasks, like any plan.

### Evidence-driven development with agents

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
| `tracker: owner/repo` or `tracker: ado:organization/project` | Sets the run's [tracking repository](#tracked-work) on the profile's GitHub host, even without a tracker link, or the Azure DevOps project whose [Azure Boards](docs/azure-devops.md#azure-boards) track it. |
| `track: #N`, `track: owner/repo#N`, `track: ado:organization/project#N`, `track: title` or `track: off` | Works on an existing issue, or an existing [Azure Boards work item](docs/azure-devops.md#a-work-item-you-name) (its Tasks go under it), creates a new run issue with a title, or turns off [tracking on GitHub](#tracked-work). |
| `project: name` | Puts the plan in a [project of several repositories](#projects-an-app-of-several-repositories): its run is tracked in the project's tracker unless `tracker:`, `track: owner/repo#N` or `track: ado:organization/project#N` names another, and its pull requests merge in the project's order. |
| `retro: off` | Skips the [retrospective](#plans-learn-from-their-runs) for this run. |
| `delegate: off` | Keeps this plan's sign-offs and declined pull request comments for people, even if delegated sign-offs are on. |
| `checks: local`, `ci` or `auto` | Says where steps whose work goes to a `pr` step run the checks their folder's pull request CI also runs: on the worker, [left to that CI](#pull-request-steps-opening-the-pull-request-from-the-plan), or whichever finished them faster. Overrides the profile's `plan checks`. |
| `model: name` | Sets the model for steps that don't have `model=`, e.g. `model: claude-sonnet-5.5`. Use it only when all model steps use the same provider. |
| `effort: level` | Sets reasoning for steps that don't have `effort=`: `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. It can span providers. |
| `context: max` or `context: default` | Sets the context window for model steps that don't have `context=max` or `context=default`: `max`, the largest the step's model offers on its provider, or `default`, the provider's normal one (see [Models](#models)). It can span providers. |
| `kind: bug`, `feature`, `enhancement`, `docs` or `task` | Says what kind of work the plan is: `bug` (something that works wrong), `feature` (something new), `enhancement` (something that works, made better), `docs` (documentation only) or `task` (work that isn't a change to a repository, such as a document, research, a decision or an event). Any case, kept in lower case; another value is refused. A tracked run's issues get its [type and label](#tracked-work). |
| `priority: urgent`, `high`, `normal` or `low` | Says how much the plan's work matters: where its work waits for room, the higher priority starts first, and no step that runs stops. Without it, `normal`. Any case; another value is refused. You can change it while the plan runs or waits; see [plan priority](#plan-priority). |
| `about: summary`, and the lines indented under it | Describes the plan in Markdown: its first line is the summary, and the lines indented under it continue it, as a step's text does, kept as written. At most 6,000 characters. A tracked run's issue shows it in an **About** section. |
| `wait: #N`, `wait: owner/repo#N` or `wait: plan N` | Holds the whole plan: no step starts until the issue is closed as completed (or the pull request merged), or until plan N has finished with its pull requests merged. See [Plans that wait](#plans-that-wait-and-plans-that-touch-the-same-files). |

Use each of these lines at most once, except `wait:`, which a plan may have several of.
`model:`, `effort:` and `context:` don't apply to sign-offs,
pull requests, team steps or `@workiq` steps. The plan check warns about an unused
choice or one a step's peer doesn't allow. Comments (`//`) stay out of the run, so say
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
| `verify=a,b` | After the model finishes, the **worker's runtime** (not the model) runs those checks in the task's folder. It records exit codes, durations and the end of their output. The step fails if any check fails. See [the exception for pull requests](#checks-that-fail-without-the-change). For Rust dependency changes use `verify=deps,fmt,clippy` (with the folder's own check names) to update `Cargo.lock` first. A model step whose work goes to a pull request uses `verify=fmt,clippy,changed` to run the tests it adds or edits before its pull request opens (see [the `changed` check](#the-changed-check)). |
| `attempts=N` | With `verify=`, the model can try up to N times (at most 5). A retry after failed checks gets the failing output. If a later `apply=` or pull request step needs the work and the worktree has no changes, the attempt fails before checks. The retry gets the reason and the previous reply as external content (secrets redacted, at most 2,000 characters). When attempts run out, the model step fails and steps that depend on it are skipped. A no-change failure keeps the last model reply before the reason in the step result and run report. A model run that stops before it finishes (a Copilot run may take up to an hour, not counting its own checks) also uses up an attempt: the next one goes on from what it changed. |
| `claims=ID,...` | The claims this step's evidence counts towards. Claims must be defined with a `claim:` line first. |
| `apply=step` | Applies that earlier step's commit (as a patch) in this step's own worktree first, to build on it or check it. The earlier step must leave changes to apply; reviews and other steps whose work nothing uses can still finish without changes. A step with no `issue=` or with the same issue checks the work independently when possible (see [squads and plans](#squads-and-plans)). If the repository moved on since that work was made, it is merged onto the repository as it is now, its conflicts left for this step's model (see *Earlier work on a repository that moved on* below). Needs edit access in a `--worktrees` folder. |
| `base=RUN:STEP` | Starts from the commit step STEP of an earlier evidence run RUN made, merged or not: its patch, from the run's signed record (which must check out), is applied in this step's worktree first, merged onto the repository as it is now if the repository moved on since (its conflicts are left for this step's model). The plan check says when the run, its step or its patch isn't there. Not with `apply=`; needs edit access in a `--worktrees` folder. A run's card has **Build on it…**, which starts such a plan. |
| `skill=a,b` | Puts those skills (instructions: procedure, rules, output format) in the step's prompt; a skill of your own only within its [sharing scope](docs/knowledge-sharing.md). See [The lifecycle](#the-lifecycle-from-a-fresh-project-to-operations) |
| `agent=name` | The step acts as that [agent](#agents): its instructions come first in the prompt, and its skills and MCP servers are added to the step's own (and its `model:`, unless the step or plan names one). Not on sign-offs. |
| `model=name` | The model the step runs on, e.g. `model=claude-sonnet-5.5` (otherwise the plan's model, the named agent's, or the peer's default). The peer refuses a model its owner doesn't allow, so a squad step goes to another member; the plan check warns when the step's peer says it doesn't allow it (see [Models](#models)). Not on sign-offs, team steps or `@workiq` steps. |
| `effort=level` | The reasoning effort its model works at: `minimal`, `low`, `medium`, `high`, `xhigh` or `max` (otherwise the plan's effort or the peer's default; a model that supports fewer takes the nearest below, see [Models](#models)). The peer refuses an effort its owner doesn't allow, so a squad step goes to another member; the plan check warns when the step's peer says it doesn't allow it. Not on sign-offs, team steps or `@workiq` steps. |
| `context=max` / `context=default` | The context window its model runs on: `max`, the largest the model it runs on offers on its provider (after a fallback, that model's), or `default`, the provider's normal one (otherwise the plan's `context:`, else the peer's default, else `max`; see [Models](#models)). A peer whose owner doesn't allow the window runs the step on the largest it allows, and the result says so. One window per step. Not on sign-offs, pull request steps, team steps or `@workiq` steps. |
| `context=a,b` / `save=topic` | Puts knowledge base topics in the prompt / saves the step's verified result as a topic. Among `context=`'s items, `max` and `default` (any case) name the context window and every other item is a topic, so `context=max,arch` does both; a topic named `max` or `default` is put in only by `context=all`. Each topic goes to the step's peer only within its [sharing scope](docs/knowledge-sharing.md), and a new topic `save=` makes starts as `own`. |
| `mcp=a,b` | Lets the model use those MCP servers the folder's owner offers you (see [MCP servers](#mcp-servers-owner-controlled-tools-for-peers-tasks)) |
| `approve @person` / `approve @me` | Instead of a model, a team member (or you) approves or rejects, seeing the earlier steps' results, or asks for changes: the steps it waits for are done again with their note, then they are asked again. |
| `changes=N` | On a sign-off: how many times its approver may ask for changes (0 to 5, default 2). |
| `team @lead:folder`, `levels=N` | Instead of a model, the lead's team does it, with the folder's team plan ([team steps](#team-steps-handing-work-down-a-level)). `levels=` (1 to 3, default 1) is how many levels down it may go. |
| `pr @peer:folder` | The folder's agent opens the pull request with the work of the steps before it there, then waits until it is merged ([pull request steps](#pull-request-steps-opening-the-pull-request-from-the-plan)). Takes `timeout=`, `issue=`, `reviewers=`, `approvers=`, `labels=`, `update=off`, `comments=off`, `ci=off`, `draft=on`, `merge=owner` or `merge=hold` and `delegate=off`. |
| `comments=off` | On a `pr` step: leave review threads for people to address. Merge conflict handling is unchanged. |
| `delegate=off` | On a `pr` step: leave review comments the worker declined for a person to decide. |
| `ci=off` | On a `pr` step: leave failing checks for people to fix. |
| `draft=on` | On a `pr` step: open a draft and mark it ready for review once its checks and reviews allow it. |
| `reviewers=me,carol,octocat` | On a `pr` step: who is asked to review the pull request, by GitHub account (`me`, a peer on your allowlist, a `#squad`'s members, or a GitHub login; `none` asks no one). Peers that review the repository are also sent a review request ([peers that review](#pull-request-steps-opening-the-pull-request-from-the-plan)). Without it, those who signed off before it are asked, and one reviewing peer, a code owner if any. |
| `approvers=auto\|ask\|people\|none` | On a `pr` step: who is asked for the approvals its pull request still needs. `auto` (the default where a peer offers approving, else people): peers that approve automatically, code owners first, then those that ask their owners, then people; `ask`: only peers that ask their owners, then people; `people`: people only; `none`: no one ([peers that approve](#pull-request-steps-opening-the-pull-request-from-the-plan)). |
| `labels=windows,ci` | On a `pr` step: labels the folder's agent adds to the pull request as it opens it, so that the workflows that run when a label is added run before the merge (at most 10; repeat it to add more). A repository's `pr_labels:` [plan convention](docs/plan-conventions.md#labels-for-pull-requests) adds its own after them. With automatic merges, the boss merges only once a check run from each workflow they start passed, or none appeared in 5 minutes; a failed one gets a CI-fix round ([labels](#pull-request-labels), [the checks a label starts](#labeled-checks)). |
| `timeout=30m` | Cancels the step if it runs longer (`s`, `m`, `h` or `d`, up to 7 days), on every peer working on it. Only the time its task runs counts: not the time it waits at its peer before it starts (for a free slot, its machine, a folder, or its peer to come back), paused time, or time the machine sleeps. Its card says how much it has used, and **Resume…** can give a step it cancelled a new one ([squads and plans](#squads-and-plans)). |
| `workiq=all` / `workiq=email,files` | Searches your Microsoft 365 (Work IQ) for the step's first sentence when the step is sent, and puts what it finds in the prompt before `Your task:`. `all` searches everything; a list names sources: `email`, `meetings`, `files`, `teams`, `people`, `connectors`. Not on sign-offs. See [Microsoft 365 search in a step](#microsoft-365-search-in-a-step-workiq). |
| `issue=#15` or `issue=owner/repo#15` | In a [tracked run](#tracked-work), the step works on the named issue instead of a new sub-issue. A bare number uses the run's repository. The task gets the issue's title and body in front of it (as external content, secrets redacted, cut at 20,000 characters, saying how much was left out), so the plan needn't repeat them. Its commit is titled with the issue's title. |

<a id="checks-that-fail-without-the-change"></a>

A failing owner-defined check is rerun on a clean checkout of the starting commit when
available. The comparison runs once per task or pull request round for that check and
starting commit. Later attempts reuse its result and note. If the check fails there too,
a step feeding a pull request or a review round leaves it to the pull request's CI;
otherwise failed checks still block the work. Such a check shows as ⚠️ with its reason, in the
same words in the pull request's Proof, the run report (`report.md`, `proofkin runs show`) and
the step's result on the plan card: "⚠️ `claims`: exit 1 in 1230.3s; it fails on this worker
without the change too, so the pull request's CI decides" (without "so the pull request's CI
decides" when it blocked its step). A check that passed keeps ✅, and a failure the change
caused keeps ❌. When the pull request step sees the pull request merged, its result (kept in
the run's record) says which of the merged head's CI checks decided and whether they passed.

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

A step line is `name [after steps] [team|pr] @peer[:folder] or #squad [options] what to do`: options
go before the task text (the plan check warns about one typed after it, but not text in
backticks, which is taken as an example). Repeating an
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
- Every result **names the model** that did the work, as its provider says (Copilot: the
  models the session's usage events name; Claude: the Agent SDK's init message; Codex: the
  thread's model, else `model` at the top of the profile's own `config.toml`). The web UI
  shows it on the task card after the provider (`Step md · Copilot · claude-sonnet-5.5 →
  worker`), and so do the worker's audit log, run records and reports, tracker comments and
  the CLI. A worker also writes it in the signed output's summary
  (``**Model** `claude-sonnet-5.5` (copilot)``), so the record vouches for it.
- An `apply=` patch may not create symlinks or touch files the model itself may not write
  (credentials, git and editor config, agent settings).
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
  repository (1 file had conflicts, which it resolved)".
- <a id="worktrees"></a>**Worktrees** (`share add --worktrees`, for a git repository): each editing task runs on
  its own branch `p2p/<peer>/<task>-<time>` in its own worktree under
  `~/.proofkin-worktrees/<profile>`, with git hooks disabled. The work is committed there and
  returned as a patch whose hash is signed. Your checkout is never touched and the tasks'
  checkouts stay separate. Review or merge the branch (`git log p2p/boss/...`) when you're
  happy. Removed worktrees keep their branch, until the agent's housekeeping deletes it once
  its work is merged or no longer needed ([Housekeeping](docs/housekeeping.md#task-branches)).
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
  unless it tracks that name, in which case the saved cache is deleted. Housekeeping removes
  them once no task used that number for 48 hours, and clears the largest once they pass
  40 GiB ([Housekeeping](docs/housekeeping.md#what-it-removes)). Different peers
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
  yours: its new files are committed.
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
- **A model run that stops**: a Copilot model run may take up to an hour of awake time, not
  counting the time it waits for its own checks (`run_check`, below; time the machine sleeps
  doesn't count either; Claude and Codex runs have no limit of their own; a step's
  `timeout=`, which counts all the time its task runs, stops any sooner). A run that stops
  before the model finishes (it runs out of time, or its provider fails) is a failed attempt:
  with attempts left, the next one goes on in the same worktree, told why the last run
  stopped. After a Copilot run, the next attempt also sees the worktree's changes since
  the task's base (`git diff --stat`, up to 30 files), its `run_check` outcomes, and the
  first lines of its last three messages (short and redacted). It is told to pick up that
  work and inspect only what it needs to finish. The output says "The model's run stopped
  before it finished: …" then
  "Attempt 2 of 3, after the model's run stopped". If it was the last attempt, the task fails
  with that error. The worker marks the result as stopped and, in a worktree, commits what
  the model changed to the task's branch if it can. The error names the branch and commit,
  and the result carries the patch when it can be sent, alongside the signed evidence.
  In a squad, another eligible member can take the step once and go on from that work
  (see [Squads and plans](#squads-and-plans)). A check that times out or reports that the
  machine ran out of disk space or memory also stops the task without spending an attempt.
  If another check found a problem in the work, a retry is told only about that problem,
  not told to fix the machine. Checks that run and fail on the work still use an attempt.
  A task that stops another way (it is cancelled, or its agent stops) also keeps what the
  model changed before its work was committed: it is
  committed to the task's branch as "… (unfinished)", without build and tool caches.
- **Checks while it works**: a step's model (Copilot or Claude) can run the step's checks
  itself while it works, with the `run_check` tool its worker gives it (MCP server
  `proofkin-checks`). The tool runs one in the task's workspace, as the runtime will
  (outside the model's sandbox, with your rights), and
  says whether it passed, with the end of its output: at most 10 runs a task, its retries
  included, each up to 30 minutes, the runtime's limit. At `full` access it also runs check
  `changed` on the workspace as it is now and up to 20 tests the model names, for tests that
  need the loopback the sandbox blocks (see [the shell sandbox](#the-shell-sandbox-full)); a
  CI fix gets the tool too, with its round's checks and named tests. The tool shares the
  workers' check slots. The 30 minutes
  start when the check runs, not when it starts waiting for a slot. The tool reports the
  wait separately from the time the command ran. It sends progress to clients that ask for
  it so they can keep waiting. A provider's transport deadline is separate from the check
  limit. The time the model waits for checks doesn't count toward a Copilot run's hour.
  A call the client cancels stops its check and still counts toward the limit;
  a cancelled call that hasn't started never runs or counts. Closing the server's input also
  stops a running check. In a step checked with `deps`, the tool runs `deps` first after
  a `Cargo.toml` changed, and a failing `deps` is the answer (see **Updating Rust
  dependencies**). These runs help the model find mistakes before it finishes; they
  aren't evidence. The runtime runs the checks again after the model, and only those runs count.
  While a runtime check is queued, the step says, for example, **waiting for a check slot on
  this machine (3 checks running)**. A step's own `timeout=` still counts that wait, as it
  counts all the time the step's task runs.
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
  [your decisions](docs/owner-decisions.md) first, as external content, and is told not to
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
  Sign-offs on Microsoft 365 changes always wait for you. The boss signs the answer as
  your delegate; the card, feed, and audit log distinguish it from your own answer.
- **Knowledge approvals** (#1551): a step that would take a knowledge topic or skill of yours
  to a peer outside its [sharing scope](docs/knowledge-sharing.md) waits for your approval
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
| ✅ proven | Every step that claims it finished, each with verified evidence: all its checks passed, or the approver approved |
| ❌ failed | A step that claims it failed or was skipped (failed checks, rejected, unreachable) |
| ⚠️ unverified | It rests on a model's word: a step that claims it has neither checks nor a sign-off (even if another step proves it), or no step claims it. The plan check warns about both before the run, and the web UI offers the fix (e.g. **Let review prove C-1**) |
| ⏳ pending | The run was cancelled before its steps finished |

A run **passes** only if every claim is proven. Runs are saved in the boss's profile under
`runs/<id>/`: `run.json`, a Markdown `report.md`, and `<step>.patch` for each commit.

A plan that relies on pull request CI can leave out `claim:` lines. If its pull request
is merged by the boss or by a person and the required checks pass (all checks if none are
required), the worker records the pull request number, merged head and check results in
its signed step evidence. The feed reports this as info instead of warning about missing
claims. If the pull request wasn't merged, had no checks, or GitHub can't confirm they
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
tests leave CPU time for the agent's connections. Each check may run for up to 30 minutes,
and on a timeout or cancellation everything it started is killed.

#### Proposed checks and Try checks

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
propose checks (the offer to [learn the repository](#learn-this-repository) follows once it
closes). It lists the folder's checks and the proposed ones, each with where it came
from: untick a check to drop it, or edit its name or command.

- **Try checks** runs the ticked checks once on the default branch, on the agent chosen
  in **Try on**: this agent, in a clean checkout of the folder's commit, or a connected
  peer that runs checks on demand (see [Running checks on demand](#running-checks-on-demand))
  and shares a folder of that name with you with full access. A peer runs its own commands
  for the checks it has there under those names; the others show *Not tried*. Each row
  shows **Passed** or **Failed** with its exit code and how long it took, and a failure's
  output. A failed check is unticked: it is left out unless you tick it again.
- A peer's try is kept as a signed evidence run, as on-demand runs are, so its times seed
  the check history squads use to pick who finishes soonest (see
  [Squads and plans](#squads-and-plans)). A try on this agent keeps no run.
- **Save checks** makes the ticked checks the folder's checks: one of its own you unticked
  is removed (and from its pull request checks). Nothing is saved before.

The API: `GET /api/shares/{name}/checks/proposed` (the folder's checks, the proposals
and where they can be tried), `POST /api/shares/{name}/checks/try` with `{"checks":
{"test": "go test ./..."}, "worker": null}` (`null` or `"here"`: this agent; else a peer's
name or id), and `PUT /api/shares/{name}/checks` with `{"checks": {...}}`.

### The lifecycle: from a fresh project to operations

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
| `spec` | Spec-driven: a feature's spec (user stories, testable acceptance criteria, security and privacy), its REST API contract with examples, a clickable UX prototype and a claim per criterion. Each is proven by built-in checks, then the product owner (who clicks through the prototype) and the tech lead accept it. See [Spec-driven development](#spec-driven-development) |
| `design` | The SDLC design of an accepted spec: architecture with context, component, UML and workflow diagrams, ADRs, data dictionary and data flows, threat model, test and operations plans, then a review pack with a deck per audience and a customer feedback document. Each is proven by built-in checks, then the tech lead, security and privacy champions, product owner and leadership review it. See [Design and reviews](#design-and-reviews) |
| `implement-spec` | The accepted spec (and design) built as specified, with a test proving each acceptance criterion (`test`, `lint`, `spec:api`, `spec:trace`), verified by a reviewer squad, then signed off |
| `implement-speckit` | A Spec Kit feature, OpenSpec change or spec document on SharePoint or OneDrive built as specified: a claim per user story, requirement and success criterion, a test per claim (`test`), verified by a reviewer squad, then signed off ([Spec Kit and OpenSpec](#spec-kit-and-openspec)) |
| `rehearse` | The feature's reviews rehearsed before they happen: agents play the tech lead, security and privacy champions, product owner, leadership and a customer in parallel, then a synthesis (`review:rehearsal`) of actions and prepared answers, and your decision. See [Rehearse the reviews first](#rehearse-the-reviews-first) |
| `review-docs` | A model's review of documents (one, several or `all`), read with the code and the spec: `review/ai-review.md`, with findings (wrong, missing, inconsistent, unclear) that say where they are and suggest a change, and the diagrams checked against the code (`review:findings`). See [Review documents with a model](#review-documents-with-a-model) |
| `improve-docs` | The findings of a review you picked, applied after your approval to the documents, or to the code where a finding says the product should change, under the design checks, then a pull request. See [Review documents with a model](#review-documents-with-a-model) |
| `readiness` | A feature's production readiness in `ready/`: requirements traced to the spec's stories and measurable, a readiness checklist and a report of each item met with its evidence or its gap (`ready:requirements`, `ready:checklist`), your acceptance, then an issue on the tracker for each gap with its Done when (`ready:gaps`). See [Production readiness](#production-readiness) |
| `perf` | Performance tests of a service or library from its SLOs: k6 load tests or benchmarks (criterion for Rust), the folder's `perf` check meeting the SLOs with no regression from the baseline beyond the margin, and a model's analysis of what is slow, its likely causes and fixes (`perf:analysis`); then your acceptance. See [Performance tests](#performance-tests-perf) |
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
| `diagnose` | Diagnosing a failed, stalled or slow step or pull request, for a lead or the boss's maintenance rounds: read the step's card, the feed and the run before acting; map each message to its cause; leave a pending automatic resume alone or take it over by hand; move a step whose peer stays away to another peer sharing the folder; review every commit the boss adds to a pull request; never weaken a test to make a check pass. It gives each common stall its signal and its safe fix: CI that never started, a step waiting on its own `proofkin` status, a ship step waiting on paused peers, and a plan waiting on an issue that stayed open after its work was done ([docs/troubleshooting.md](docs/troubleshooting.md)) |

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
in [plugins](#plugins-skills-agents-and-mcp-servers-packaged-together). A linked
repository's folder can have a skill of its own, drafted from its docs and build files and
reviewed by you, that its tasks follow unless their step names skills: see
[Learn this repository](#learn-this-repository). Each skill of your own has a
[sharing scope](docs/knowledge-sharing.md), as knowledge topics do, which says which peers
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
(built in, profile, plugin, repository) and which one wins: [docs/skills.md](docs/skills.md).
The repository's development skill (named `dev` or ending in `-dev`, else its only one) also
gets [development lessons](docs/skills.md#development-lessons) from its merged plan pull
requests, proposed by a pull request a person merges.

#### Agents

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
- Agents also come in [plugins](#plugins-skills-agents-and-mcp-servers-packaged-together),
  where they follow the plugin's own skills.

In the web UI, **Plugins & tools › Agents** adds one (pasted, or loaded from a file) and
lists yours and your plugins' with what each uses and its instructions. In the plan editor,
each task card has an **Agent** field, and the text view lists agents beside the plan.

#### The agent factory

The [agent factory](docs/agent-factory.md) turns your description into an agent that proves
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
- The `stand-in` template is the [stand-in](#stand-in)'s: read-only, with its requirements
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
  evaluation worker leads its team with that plan (as a [team step](#team-steps-handing-work-down-a-level),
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
  [Models](#models)), and its result and audit say which model failed, why, and which did the
  work.
- Its tasks' audit entries name the release (`fin-analyst@1.2.0`), the attempts and checks,
  and what refused them, never their text: `factory metrics` and the **Agents** section of
  `proofkin ops report` count them by release.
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
- An **improvement** is written by your model from the active release's blueprint, its
  failing cases with their outputs (secrets redacted), its deployments' failed tasks
  (outcomes only, never their text) and your note. It becomes the agent's draft: other
  instructions and skills, maybe new requirements and cases, and a regression case for each
  failing one; it asks for nothing more, and keeps every requirement and case it had. It is
  shown as a diff next to the active release; only a release changes what runs.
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
  edits all of it, its eval suite too. Both are checked as you save.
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
release. Other agents draft, check and evaluate agents [over MCP](#connect-other-agents-mcp-and-a2a);
releasing, deploying, approving, publishing, importing, drift watches and improvements stay
with you.

**Plan check.** Before a plan runs, it is checked against what exists now:

- connected peers, and the folders they share with you (each folder's checks, your access
  there, worktrees);
- your squads, and for a step on the built-in `#any`, whether a connected peer can run it
  (a squad of your own named `any` hides `#any`, and the check warns);
- knowledge topics, skills and agents.

`verify=` with the folder's own checks needs full access (the built-in `spec:`, `design:`,
`review:` and `agent:` checks need only read access). The built-in `deps` check needs
full access in a `--worktrees` folder whose repository has a committed `Cargo.lock` at
its root. `apply=` needs a `--worktrees` folder, and approvers must be connected. A step
that applies another step's work to check it on the peer that made it
gets a warning ([squads and plans](#squads-and-plans)). A plan with errors is not started, and
every reason is listed. The web UI checks plans as you type and shows the problems under
the editor. Common messages and what to do about them are in
[Plan check messages](docs/troubleshooting.md#plan-check-messages).

<a id="github-repositories"></a>

**GitHub repositories.** Sign a profile in with one of your GitHub CLI accounts, then link
repositories. Each is cloned with that account into `~/.proofkin-repos/<profile>/<name>` and
shared as a folder with a worktree per task. Peers you share it with see its repository in
`/peers` and in the web UI's folder choices, as `owner/repo` (with the host in front if it
isn't github.com). Other peers don't see it, and unlinked folders don't report a repository.
The token is fetched from `gh` when needed.
It reaches git only as an HTTP header in the environment: never on a command line or in
the clone's config. A worker builds in its clone and worktrees with the Rust toolchain
rustup picks there. `proofkin doctor --profile <name>` shows it for each folder whose checks
run Cargo, in the folder and in the profile's worktree root (`~/.proofkin-worktrees/<profile>`,
for a folder shared with worktrees): the toolchain; where it comes from (the default, a
directory override, `RUSTUP_TOOLCHAIN` or `rust-toolchain.toml`); `rustc`'s version against
the repository's `rust-version` (the package's, else the workspace's); and, when a check
uses them, whether `clippy` and `rustfmt` are installed. A line marked `MISS` ends with its
fix, such as `rustup update stable`, `rustup override set stable --path <folder>` or
`rustup component add clippy --toolchain <toolchain>`. Doctor only asks rustup and `rustc`
(with `RUSTUP_AUTO_INSTALL=0`, so rustup 1.28.1 or later installs nothing) and changes
nothing; it sees this shell's environment, so a `RUSTUP_TOOLCHAIN` set only where the agent
starts doesn't show. If its checks fail while CI is green, see
[A worker that can't build](docs/troubleshooting.md#a-worker-that-cant-build); if they are
slow on Windows, see
[Faster builds on a Windows worker](docs/troubleshooting.md#faster-builds-on-a-windows-worker).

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
plan drafter and the plan check read their [plan conventions](docs/plan-conventions.md), and
the plan check and a run's start find there the [repository skills](docs/skills.md) a step
names. So it brings them up to date the way a task's agent does, on its own machine: it
starts no task in them, and you needn't `repo sync`.

- **Before it drafts a plan** (or **Improve this workflow…** suggests changes to one): the
  clone of every linked repository, as the drafter reads all their plan conventions.
- **Before it checks a plan or starts a run**: the clone of each linked repository the
  plan's folders use, whether in the web UI, in the console's `/plan` or for another agent
  over MCP or A2A.
- **Every 10 minutes** while it runs, with the web UI or in the console: every linked clone,
  so they don't fall behind while all the steps run on peers.

Like a task's, each update reuses a fetch from the last minute, so a plan checked as you
type doesn't fetch each time. A [scheduled](#scheduled-plans) run starts with the clones as
they are, as the scheduler doesn't wait. If it names a skill its repository added after the
clone's last update, it is tried again every 2 minutes for an hour, and the 10-minute update
brings the clone up to date meanwhile. A resumed run also starts with the clones as they are:
its steps' skills were found when it first started.

The boss moves a clone only as a task's update would, with the same account: the profile's
GitHub account, or for a repository on [Azure Repos](docs/azure-repos.md) the account it was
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
[Proposed checks and Try checks](#proposed-checks-and-try-checks)), **Sync**,
**Lessons** (the repository's [development lessons](docs/skills.md#development-lessons) and
their switch), and **Open PR** on each task branch. Digital workers use their owner's GitHub account. A plan can also open pull
requests itself: see
[pull request steps](#pull-request-steps-opening-the-pull-request-from-the-plan).

#### New repository: starting an app

**New repository** (in **Get started**, on the **GitHub** card in Settings, or
`proofkin repo create`) makes a GitHub repository with the profile's account, seeds its
first commit from a starter and links it as a folder with the starter's checks, so you
can start an app without setting it up on GitHub first. Pick its name, its owner (your
account or an organization you belong to), private (the default) or public, a starter, a
license GitHub knows (`mit`, `apache-2.0`…) and whether it also gets Proofkin's
[spec and design starters](#spec-driven-development):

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
**New from an idea** (a [flow from an idea](#from-an-idea) in it). **Link it on** can link
it on one of your digital workers instead, with full access for you and pull request steps,
ready for a flow from an idea.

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
[From an idea](#from-an-idea)'s new repository does. With `grant` (allowlisted peers' names), it also shares
the folder with them, but another person's peer only if the GitHub account it proved can read
the new repository (see
[Linked repositories follow GitHub's permissions](#linked-repositories-follow-githubs-permissions)).

#### Connect a repository

**Connect a repository** (`proofkin repo connect`) brings an existing GitHub or Azure DevOps
repository in: it is cloned on your digital workers with the repository's account (gh auth or a
GitHub token; az login or an Azure DevOps token), Proofkin finds how to build, test and lint it,
drafts its skill, finds its CI (GitHub Actions, or Azure Pipelines on Azure DevOps) and offers a
first plan, and each stage asks for your OK before it changes anything. In the web UI,
**Connect a repository** on Settings › GitHub takes you through the same stages. See
[docs/connect-repository.md](docs/connect-repository.md), and the
[get-started guide](docs/get-started.md) for where it fits.

```powershell
proofkin repo connect https://github.com/acme/shop --worker builder --gh-user alice --profile alice
proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --az-user alice@example.com --profile alice
proofkin repo show shop --profile alice   # how well Proofkin fits it
```

Its last stage shows how well Proofkin fits the repository, as `proofkin repo show <folder>`
and `GET /api/repos/{folder}/fit` do at any time: a row each for Host, Tracker, CI, Merge
rules and Workers, each saying whether it works fully, works partly, needs a person or is
missing, why (*Merge rules: 2 required reviewers: pull requests wait for people*), and the
fix, with a link to the setting or the doc. It reads only what Connect a repository and
`proofkin doctor` read already, and changes nothing. See
[How well Proofkin fits it](docs/connect-repository.md#how-well-proofkin-fits-it).

#### Repositories without CI

The boss merges a plan's pull request only once CI has run on its head, so in a repository
without a GitHub Actions workflow nothing merges by itself: the
[pull request step](#pull-request-steps-opening-the-pull-request-from-the-plan) waits 30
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

#### Learn this repository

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
  ([docs/skills.md](docs/skills.md)), which every model task in its folders follows, whoever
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
  keeps in `.proofkin/skills/` go with its tasks either way ([docs/skills.md](docs/skills.md)).
- **Draft again** drafts from the saved skill and the files as they are now. While you
  review and edit, the dialog shows the changes from the saved skill as a diff, and the
  saved skill stays in use until you save. **Discard the draft** drops a draft; **Stop
  using the skill** takes the skill off the folder's tasks. Unlinking the repository removes
  its folder's share, and the skill and the draft with it.

#### When a task branch is done with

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
change](#checks-that-fail-without-the-change) for ⚠️). If your profile has the evidence run that holds the
record (a plan or task you ran), its verdict and claims are added. The web UI's pull
request form shows the proof before you open it (**Add the proof**, on by default);
`repo pr ... --no-proof` leaves it out. Opening the pull request also publishes its head
commit's record, and only that one, to the repository's notes ref
(`refs/notes/proofkin`) to the repository, so others can fetch the record and re-check it:
`git fetch origin refs/notes/proofkin:refs/notes/proofkin`. If that push fails, the pull
request still opens and the proof says the record stays on your machine. Only that pull
request's record is published; other records in the clone stay local.

<a id="tracked-work"></a>

**Tracked work: issues and a GitHub Project.** A run can be tracked in any repository on
your profile's GitHub host. Set `tracker: owner/repo` in the plan, or use
`track: owner/repo#N` to work on an issue in that repository. You don't need a dedicated
tracker repository or a tracker link. Link a tracker if you want its repository to be
used by default. With no link and no repository named for the run, it stays untracked.

**Tracked work in Azure Boards.** A run can be tracked in an Azure DevOps project's Azure
Boards instead (#1891): set `tracker: ado:organization/project` in the plan, or use
`track: ado:organization/project#N` to work on an existing work item there, or link the
project as a tracker (`proofkin tracker link ado:acme/shop`, with `--for tasks` for task
plans, or **Link** on the **Tracker** card). The run gets a work item of the project's
backlog type (User Story, Product Backlog Item, Issue or Requirement), or of the type the
link names (`--work-item-type`), and each step a Task under it. A Task's state follows its
step: in progress while it runs, closed once it is done with nothing to merge or once the
run's pull request with its work merges, and back to New (To Do, Proposed) if it fails. When
the run ends, its work item gets the run's summary, and is resolved if the run passed with
every Task closed. Proofkin makes them with the account of a repository you connected in
that project, which needs Work Items (Read & write) there; without it, the run goes on
untracked. Such a run works on no GitHub issue (`track: #N`, `issue=`), and has no plan
record, labels or GitHub Project board. See [Azure Boards](docs/azure-devops.md#azure-boards).

With `track: ado:organization/project#N`, the run works on that work item as
`track: owner/repo#N` works on an issue, and makes none of its own: it comments on work item N
as the run starts, resumes and ends, puts its Tasks under it, and leaves its state as it is,
since it may hold other work
([A work item you name](docs/azure-devops.md#a-work-item-you-name)).
[Drafting a plan with a model](#drafting-a-plan-with-a-model) takes such a work item where it
takes an issue: Proofkin reads its title, description, acceptance criteria and discussion with
the same account, which needs only Work Items (Read) for that, and the model gets them as
external content
([Drafting a plan for a work item](docs/azure-devops.md#drafting-a-plan-for-a-work-item)).

If all work folders that report a repository name the same one on your GitHub host and
it's different from the tracking repository, the plan check warns and offers to add
`tracker: owner/repo`. Sign-offs, `@workiq` and team steps, and steps with no named folder
are ignored. The check doesn't suggest a move for `track: off`, a plan that names its
repository (`tracker:`, or `track: owner/repo#N`), or `kind: task`, which may belong in a
private tracker. The fix preserves any existing
step issue references. If the run names an existing issue, the fix says it will track on a
new issue instead. Tracking never moves unless you change the plan: check who can read
that repository before accepting the fix, because the issues will contain the plan's text.

When a run is tracked:

- the run gets an **issue**, and each step a **sub-issue** of it, assigned to your GitHub
  account. A step's issue is *blocked by* the issues of the steps it runs after;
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
  IDs) and the verdict. While the run is [paused](#plan-pause), its status says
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
- a run in a linked tracker repository uses that tracker's **board**, if set. A run in
  another repository uses the main tracker's board if set, and no board otherwise.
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
  record instead. A sign-off's note, its approver's own words, is posted as written. A plan
  imported from a Microsoft 365 document quotes it in its claims and steps, so it says
  `track: off` ([Spec Kit and OpenSpec](#spec-kit-and-openspec));
- each step's task carries its issue (and those of the steps whose work it applies; a pull
  request step's carries those of the work it opens too). The worker's commit references
  them (`Refs: acme/shop#15` trailers), `repo branches` and the
  web UI show them, and a pull request from the branch **closes** them (`Closes #15` in
  its own repository or `Closes acme/shop#15` in another). GitHub links the pull request
  to the issues and closes them when it merges. The run's
  issue waits *In review* until then (or, if it has other open sub-issues, where it was)
  and is closed once all its sub-issues are (checked every 10 minutes by a running
  agent, or now with `tracker sync`), if a run made it: an issue you named with
  `track: #N` or `track: owner/repo#N` goes back where it was and stays open (from *Done*
  it goes to *Todo* instead, as the board's workflow would close it). When a run that
  passed ends and its pull request steps' pull requests merged, it closes as completed its
  own step issues they left open, each with a comment naming the pull request, so its issue
  doesn't wait for them (#1695): one a pull request missed, or one its saved state lost,
  which it finds by its step's marker among the run issue's sub-issues. A failed step's
  issue, and one whose work waits for a pull request the run didn't open, stay as they are. The
  **Tracker** card lists run issues waiting for sub-issues under *Left open until their
  sub-issues close*: how many are closed, and the open ones with the pull request that
  will close them, or *no pull request yet*. Runs outside the linked trackers are listed
  with their repository and settled by the same checks.
  **Check now** (`tracker sync`) closes what can be closed at once and says what is still
  open; `tracker status` prints the same list.

```powershell
proofkin github login --gh-user alice --profile boss
proofkin github grant project --profile boss   # once: the board needs the project scope (or Grant access on the Tracker card)
proofkin tracker link acme/shop --project https://github.com/users/alice/projects/4 --profile boss
proofkin tracker status --profile boss   # the board's statuses, or why it isn't updated
proofkin tracker items --profile boss    # what is on the board, by status, with agents and pull requests
proofkin tracker add --open --closed --profile boss   # put the repository's existing issues and pull requests on the board
proofkin tracker sync --profile boss     # close run issues whose pull requests have all merged
```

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
check settle both trackers.

Unless the plan names a repository, a `kind: task` plan uses the tasks tracker when
linked, otherwise the main tracker. Other plans default to the main tracker. The plan
check warns but doesn't stop a task plan tracked in a public repository. Name a private
repository with `tracker: owner/repo`, link one for tasks, or add `track: off`.
A restarted or resumed run keeps the issues in its original repository even if that
repository isn't linked.

In plan text, `track:` says what the run works on, and `issue=` what a step works on.
For a plan that does one issue's work, put `issue=#N` on the step that does the work.
The step gets the issue's title and body, and its pull request closes the issue on merge.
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
is more than a minute old, every minute while someone has looked at it in the last 10
minutes, and a few seconds after Proofkin files, plans or closes an issue or changes one on
the board. A refresh never holds up the dialog: it shows the list it has, then swaps in the
new one when it arrives, keeping your place. Every 30 minutes a refresh reads every item
again, as a read of changed items can't see removed ones, and changes made outside this
agent show up with the timer. The first time, with no list kept, it shows items as each
page of 100 arrives (*more items coming…*). The dialog and the page behind it never go
blank while it loads, and an error shows above the list, which stays. It reads closed
sub-issues from GitHub only while **Show closed sub-issues** is on, and one level of
sub-issues at first: an item's deeper tree is read when you open it, or click *Show N more
sub-issues*, and **Plan it** reads the whole tree before it plans. Each item is a row: its
number and title (whole: a long title wraps between its words, never inside a name with a
hyphen), *N of M done* with a small progress bar, and its actions. Its tree opens
and closes under it with the arrow before it, and starts closed when it has more than 5
open sub-issues. The tree holds its open sub-issues and theirs, three levels down, as
indented lists; a closed one shows only where an open one sits under it, dimmed, and the
tree says how many closed sub-issues it hides (*3 closed hidden*). **Show closed
sub-issues** shows them all, and the page remembers it. Each sub-issue links to GitHub (in
a new tab) with its status on the board (else *open* or *closed*) and what it still
needs, when it is on the board too (*needs #836*; needs already met are left out). Items
still open with every sub-issue done go in a last group, **All sub-issues done (N)**,
closed at first, so you can see what to close. **Filter** keeps the items and open
sub-issues whose number or title has what you type, at once, from the items shown, and the
groups' counts follow it. The
tracker reads every open sub-issue of an issue, past the first 50, up to GitHub's 100.
The tree says how many open sub-issues it doesn't show, and the item's
own line what it still needs. Tab walks the tree in order, and screen readers hear each list's
level; text and dimmed titles use the theme's colors, AA in both themes, as
[docs/ux-guidelines.md](docs/ux-guidelines.md) asks. **Plan it** and **Draft with a
model…** are on the item's own line, and each open sub-issue has its own **Plan…** menu
button with both, named for it (*Plan #838*) and reached by Tab after its link. They plan
just that issue's open tree and what it needs. **Plan it** starts a plan on an
item, of the kind its labels say (`bug`, `feature`, `enhancement`, `documentation` or
`task`). With open sub-issues, the run is tracked on the item. It gets a step for each open
issue at the bottom of the item's open sub-issue tree, each with `issue=` on `#any:<folder>`
(the first folder a worker shares with you, else `#any`). An issue with open sub-issues is
worked through them, and closed issues are left out with everything under them.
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
**Draft with a model…** has your profile's model draft the plan from the issue's text. It
also gets the item's tree and needs as **Plan it** reads them, with what **Plan it** would
make of them, as external content of at most 12,000 characters (**Plan › From an
issue…** opens the same list). The cycle message is plain text in an alert in the item's
row, and the buttons are labelled and reachable from the keyboard, as in
[docs/ux-guidelines.md](docs/ux-guidelines.md).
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
**Add existing issues** (`tracker add`) puts the
repository's issues and pull requests on the board, with a status from their state (open
issues to do, open pull requests in review, closed and merged ones done; statuses already
set stay). Tracked steps link their issue, and a plan its run's.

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
[goes on after a restart](#plan-resume) takes it up, and makes the others. When the run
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
failed or haven't finished). When that commit has the [UX check](#the-ux-check)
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
release on GitHub. [Releasing](#releasing) shows it with Proofkin's own releases.

```powershell
proofkin release publish v1.3.0 --notes notes.md --profile boss                  # the tracked repository's default branch head
proofkin release publish v1.3.0 --notes notes.md --repo acme/shop --sha 1a2b3c4 --profile boss
```

**Knowledge base.** Each profile has a private knowledge base of Markdown topics.

- A step with `save=topic` stores its result there. Only verified results are stored, with
  the run and peer they came from.
- A step with `context=a,b` (or `context=all`) gets those topics in its prompt. `max` and
  `default` among them name the step's [context window](#models) instead, so a topic with
  either name is put in only by `context=all`.
- Each topic, and each skill of your own, has a **sharing scope**, which says which peers plan
  steps may give it to: `private`, `own` (your [own peers](#your-own-peers)), `peers` (your own
  and the peers and squads it names) or `any` (#1551). Topics and skills from before scopes
  keep `any`, and a new topic starts as `own`, one `save=` makes included. A topic you mark
  personal, and one made from Microsoft 365 content without label information, is `private`
  until you give it a scope. Beyond its scope a topic or skill goes to a peer only once you
  approve it, every share is an [audit line](#audit-log), and a peer that gets it keeps none of
  it until its owner says so. Microsoft 365 labels still apply on top. See
  [Sharing your knowledge with peers](docs/knowledge-sharing.md).

So reverse-engineered architecture, risks, designs and insights build up across runs.

```powershell
proofkin kb list | show <topic> | add <topic> <file.md> | remove <topic> | search <words> --profile boss
```

**Importing from Microsoft 365.** `proofkin kb import workiq <topic> --query "..."` searches
Work IQ and keeps what it cites as a topic for `context=`:

```powershell
proofkin kb import workiq invoice-retention --query "invoice retention decisions" `
  --from meetings,files --profile alice
```

- `--from` takes the sources of a step's [`workiq=`](#microsoft-365-search-in-a-step-workiq)
  option (`all` by default, or a list of `email`, `meetings`, `files`, `teams`, `people`,
  `connectors`) with the same rules. The import says when it falls back to `grounding`
  without connectors.
- The topic is marked as Microsoft 365 content with the labels of the results kept (`unknown`
  for a result without label information), so a peer only gets it if its `--m365` grant
  includes those labels: a topic with people results goes to no peer. A topic with `unknown`
  among its labels is also `private` until you give it a
  [sharing scope](docs/knowledge-sharing.md); another new one starts as `own`. Its front matter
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
- The search counts in the [audit file and budgets](#work-iq-audit-file-and-budgets) as a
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

### From an idea

**New from an idea** (the **From an idea** panel above Tasks, or `proofkin idea new`) takes
an idea from its problem to an implementation in three stages. Each stage runs built-in
playbooks as plans, and waits for your approval before the next one starts:

1. **Spec and prototype** ([spec.plan](playbooks/spec.plan)): user stories, acceptance
   criteria, the REST API and a runnable UX prototype.
2. **Architecture and design** ([design.plan](playbooks/design.plan)): the design package
   with its diagrams, and the review pack.
3. **Readiness and the implementation plan**: [readiness.plan](playbooks/readiness.plan),
   then [implement-spec.plan](playbooks/implement-spec.plan) once readiness passes.

[docs/from-an-idea.md](docs/from-an-idea.md) walks through it in order, from the problem to
the last stage's approval.

You write the idea (the problem it solves, its users and its constraints; its first sentence
names the flow), with any [images and attachments](#attachments-in-a-message) of the
problem (kept with the flow,
given to the steps that plan from it, never posted to the tracker), then pick the peer or
squad that does the work and where the work goes. The dialog offers the connected peers that
run coding tasks and the squads (such as `#devboxes`) with one, marking paused and offline
ones and never picking one of them for you; Microsoft 365 workers, which don't run coding
steps, aren't offered. A squad's members that share the folder do its steps:

- **A folder the peer shares.** The flow's plans run there.
- **A new repository.** A GitHub repository is made with your account, as
  [New repository](#new-repository-starting-an-app) makes it: pick its starter (its checks
  and CI come with it), private or public, and its owner, and confirm them before anything
  is made. It is linked as a folder of the peer, taking pull request steps:
  - On one of your digital workers, with full access for you. Restart the worker (or start
    it); the spec starts once it shares the folder.
  - On a connected worker that isn't one of your digital workers, such as an agent on
    another machine. The worker must let you control it (`proofkin peers control <you> on`
    on its agent) and run a release that links new repositories. Before you confirm, the
    worker is asked whether it could link the repository: it must be signed in to GitHub on
    the repository's host, and have no folder of that name. If it counts you as another
    person's peer, not its owner's own, you must also have proven your GitHub account on
    that host to it, and it checks that your account can read the repository before it
    clones it (see
    [Linked repositories follow GitHub's permissions](#linked-repositories-follow-githubs-permissions)).
    Once the repository is made, the worker's own agent clones it with its own GitHub
    account, which must be able to read it. It shares the folder with you at once, at the
    access its allowlist gives you (no more, and read-only if your account can only read
    it), and the spec starts. If the worker can't clone it, the repository stays on GitHub
    and you're told how to link it on the worker's agent.
  - On a squad, such as `#devboxes` (`proofkin idea new --peer '#devboxes' --new-repo
    NAME`, or the squad in the dialog): it is made once and linked on each member that
    can have it, as above, so the squad's steps run there. You're told why each other member
    doesn't get it. The spec starts once one of them shares the folder.

  `proofkin idea new --new-repo` asks the running web UI what it would make, so it works for
  any of these.
  If the starter has no `test` or `lint` check the flow needs (the empty starter has none),
  you're told to add it before the implementation runs.

As soon as you pick a peer or squad, a folder, a new repository's worker, name, starter or
owner, the reviewers or the checks, the dialog asks the agent whether the choice can work,
and says why not next to its field, in the agent's words:

- a peer that isn't connected (unless it is paused by you or one of your digital workers,
  whose steps wait for it), or runs no coding tasks;
- a squad that doesn't exist, or has no connected member that runs coding tasks;
- a folder the peer doesn't share with you, or that you may only read (for a squad: no
  connected member may work in it);
- a worker or squad that can't have the new repository: not connected, its agent too old,
  it doesn't let you control it, it isn't signed in to GitHub, or the name is taken (the
  name is checked once you've typed it);
- a reviewers squad that no longer exists;
- the implementation's checks the folder or starter doesn't offer, or that need more access
  than you have there. These don't stop Start: add them before the implementation runs.

**Start** runs the same check first, and stops at the first field that can't work, saying
why; `POST /api/ideas` (and so `proofkin idea new`) refuses for the same reasons before it
makes anything. `POST /api/ideas/check` takes the dialog's choices and answers `problems`,
the reason for each field (`peer`, `folder`, `repo`, `reviewers`, `checks`), and
`blocking`, the first that stops Start.

Under **Reviewers and checks** you pick the squad that reviews the implementation, one of
yours that can (when none can, the dialog says how to make one; `proofkin idea new` without
`--reviewers` takes `qa` if you have it, else `#any`), and name the folder's checks it runs
(defaults `test` and `lint`). The plans are asked to build the idea, and you are the approver
of their approval steps.

**Next** previews what Start runs before anything does: the three stages, each stage's plans
(built as Start builds them) and their steps, where each step runs (`@peer:folder`,
`#squad:folder`, or who signs it off) and its checks, how many model runs each stage makes
(and at most, when steps try again while their checks fail), and, once recent flows' runs
show it, about how long each stage takes (the middle of each playbook's last five passed
runs). Building the preview makes no flow, run, repository or issue. The first stage's plan
can be edited there: it is checked like any other plan (the plan editor's check; with a new
repository, its folder isn't missing yet), the stages show it, and Start runs it as you left
it on the stage's first attempt (doing the stage again plans it from the playbook, with your
note). Start stops on its errors, and `POST /api/ideas` refuses them too. **Back** goes to
the choices, keeping your edit while they give the same plan. `POST /api/ideas/preview`
takes the dialog's choices, with `plan` for an edited first plan, and answers `preview` (its
`stages`, each with `plans`, `model_runs`, `most_model_runs` and `took`) and `check`.

**In Git.** When the folder takes pull request steps, each stage's plans end with a pull
request step that lands the stage's work in the folder, so its history is in Git. The stage
waits while its pull request is open, and asks for your approval once it is merged. If the
folder doesn't take them, the work stays on the plans' branches and the approval request
says so.

**Approvals.** When a stage's plans pass, you're asked to approve the stage (in the flow's
page, and in Approvals like any request):

- **Approve** starts the next stage, or finishes the flow after the last one.
- **Ask for changes** does the stage again at once, with your note sent with the idea.
- **Reject** stops the stage until you redo it. A stage whose plan fails or is cancelled
  stops too. **Do it again** (with a note on what to change; empty keeps your last note)
  starts it over.

**The flow's page** (**Open** on a flow) shows the idea and each stage with its status,
attempts and plans. Each plan has **Graph**, and once it has ended, **Documents** (the
[Documents view](#the-documents-view) with its diagrams), **Evidence run**, and for the spec
**Open prototype** (the [prototype preview](#spec-driven-development)). **Flow graph** draws
the stages' plans and approvals as a graph. **Pause** stops the flow: no plan of it starts
and you aren't asked until you **Resume** it, and its running plan pauses and resumes with
it. The page follows the [UX guidelines](docs/ux-guidelines.md): every control works with
the keyboard, focus stays on the control you used as the page redraws and returns to the
button that opened a dialog, errors show inline in the server's words, buttons say what runs
("Starting…"), and the colors meet WCAG AA in both themes.

**Durable.** A flow is a file in the profile's `ideas` folder, saved at each change. After a
restart it carries on where it was: a running plan resumes with the other plans and isn't
started again, and an open approval is asked again as the same request.

```powershell
proofkin idea new --problem "Shoppers can't find their past orders." --users "Web shoppers" `
  --peer alice --folder app --profile boss          # or --new-repo orders, on any worker or squad
proofkin idea new --problem "Shoppers can't find their past orders." --peer builder `
  --new-repo orders --starter node --public --owner acme --profile boss   # asks first; --yes skips
proofkin idea list --profile boss
proofkin idea show idea-1 --profile boss
proofkin idea pause idea-1 --profile boss           # and: proofkin idea resume idea-1
proofkin idea redo idea-1 --note "Add a search by order number" --profile boss
```

The commands talk to the profile's running web UI (`proofkin ui`), which runs the flows.

### Spec-driven development

Write down and agree on what to build before anyone builds it: a **spec**, a **REST API
contract** and a clickable **UX prototype**, each checked by Proofkin and accepted by
people. Development then starts from evidence, with one claim per acceptance criterion.

A **spec package** lives in the project folder:

| File | What it holds | Checked by |
| --- | --- | --- |
| `spec/SPEC.md` | Problem, users, user stories (`- US-1: As a ..., I want ..., so that ...`), acceptance criteria tied to a story (`- AC-1 (US-1): Given ..., when ..., then ...` or `... must ...`), non-functional requirements (security and privacy included), out of scope, open questions | `spec:spec`: every story has a criterion, every criterion names an existing story and is testable, ids are unique, security and privacy are covered |
| `spec/openapi.json` | The REST API contract (OpenAPI 3, JSON). Each operation lists the criteria it serves: `"x-acceptance": ["AC-1"]` | `spec:api`: `operationId` and summary, a 2xx and a 4xx response, a JSON request body for POST/PUT/PATCH, and every example matches its schema (types, required properties, enums, `$ref`) |
| `prototype/index.html` | A self-contained, clickable prototype that uses the API's examples as data. Screens are marked with what they show: `data-story="US-1" data-ac="AC-1 AC-2"` | `spec:ux`: no external resources and no server calls; every story is shown |
| `evidence/claims.json` | A claim per acceptance criterion (`"id": "AC-1"`), which development proves with tests. Claims may also be in files of their own in `evidence/claims/` (`<issue>-<name>.json`, the same `claims` list), which `spec:trace` reads too | `spec:trace`: every criterion is covered by the API or the prototype and claimed; nothing refers to an unknown id |

Start from a working example, edit it, and check it as you go:

```powershell
proofkin spec init "Wishlist" --dir D:\src\shop    # a starter package that passes every check
proofkin spec check --dir D:\src\shop              # or: spec check api|spec|ux|trace
```

Or let agents write it. The `spec` playbook runs four steps on a peer, each in the
folder's worktree and building on the previous step's commit:

1. **spec**: `write-spec` skill, `verify=spec:spec`;
2. **api**: `api-contract` skill, `verify=spec:spec,spec:api`;
3. **ux**: `prototype-ux` skill, `verify=spec:ux`;
4. **trace**: `spec-to-claims` skill, all four checks.

Each step gets up to three attempts, each told what failed. The product owner then
accepts the spec and prototype, and the tech lead accepts the API contract.

- **Built-in checks** (`spec:spec`, `spec:api`, `spec:ux`, `spec:trace`) run in the
  worker's runtime after the model, like the folder's own checks, and are signed into
  the evidence. They only read files, in the runtime itself, without following symbolic
  links. So a peer may ask for them with any access, and no folder has to define them.
- **Prototype preview.** A step whose commit creates `prototype/` files gets an **Open
  prototype** button in the web UI. An approval step after it sends the approver the
  prototype, so the product owner (you, or a teammate on their own agent) clicks through
  it from the approval card before answering. The same works from a saved run's report,
  and for a folder you share (**Preview prototype**).
  - Previews open in a new tab at an unguessable link that expires after 2 hours.
  - They run in a CSP sandbox: an opaque origin, no network, no form posts. A prototype a
    model or a peer wrote can't reach your agent's API or token.
- **Then build it.** Merge the spec branch (`repo pr`, or `git merge` the `p2p/...`
  branch), then run `implement-spec`. The model builds the API exactly as the contract
  says and the UI as the prototype shows, and names a test for every criterion in
  `evidence/claims.json`. `test`, `lint`, `spec:api` and `spec:trace` must pass. A
  reviewer squad applies the change on its own copy and checks it independently, then
  someone signs off.

```powershell
proofkin share add shop D:\src\shop --access full --worktrees --check test="npm test" --check lint="npm run lint" --profile alice
proofkin playbook explain spec
proofkin playbook show spec --set peer=alice --set folder=shop --set change="Shoppers save items to a wishlist" `
  --set change_id=wish --set product_owner=carol --set tech_lead=me > wish.plan
proofkin playbook show implement-spec --set peer=alice --set folder=shop --set change="Wishlist" --set reviewers=qa > build.plan
```

### Spec Kit and OpenSpec

Already writing specs with [Spec Kit](https://github.com/github/spec-kit) or
[OpenSpec](https://github.com/Fission-AI/OpenSpec)? Import a feature as an evidence plan:
its requirements become the plan's claims, and peers implement it with a test per claim.

| You give | Claims (proven by the folder's tests) | Signed off |
| --- | --- | --- |
| A Spec Kit feature, `specs/NNN-name/` (`spec.md`, `plan.md`, `tasks.md`; the project's `.specify/memory/constitution.md`) | `US-1`... per user story (*each of its acceptance scenarios passes*), `FR-001`... per functional requirement | `SC-001`... per success criterion |
| An OpenSpec change, `openspec/changes/<id>/` (`proposal.md`, `tasks.md`, `design.md`, deltas in `specs/<capability>/spec.md`) | `<capability>-1`... per ADDED or MODIFIED requirement (REMOVED and RENAMED ones become instructions) | `ACCEPT`: it does what the proposal says |
| An OpenSpec capability, `openspec/specs/<capability>/` | `<capability>-1`... per requirement | `ACCEPT` |
| A Microsoft 365 document: a Word (`.docx`), Markdown (`.md`, `.markdown`) or text (`.txt`) document on SharePoint (`*.sharepoint.com`, `*.sharepoint-df.com`) or OneDrive (`onedrive.live.com`, `1drv.ms`), by its link (`--from <link>`), read through Work IQ | Read as a Spec Kit `spec.md`: `US-1`... per user story, `FR-001`... per requirement | `SC-001`... per success criterion; `DOC-1` for a document with neither user stories nor requirements |

The plan has three steps: **impl** on the peer you pick (`implement-change` skill, the
folder's `test` check, up to 3 attempts, the tasks done in order and ticked off),
**verify** by a reviewer squad on its own copy of the commit, and **signoff** of what
tests can't prove. The spec itself (condensed to fit a prompt, the constitution included)
is saved as knowledge topic `spec-<feature>` (or `openspec-<change>`) and given to both
model steps, so peers need no copy of it. Open questions (`[NEEDS CLARIFICATION]`), a
missing `plan.md` or `tasks.md`, and stories without acceptance scenarios are flagged as
warnings at the top of the plan. Only regular files inside the feature's folder (and the
project's `.specify`) are read, at most 1 MB each: links out of it, devices and pipes are
refused, since what is imported goes to peers.

```powershell
proofkin spec import D:\src\shop\specs\001-photo-albums --profile boss --set peer=alice --set reviewers=qa > albums.plan
proofkin spec import D:\src\shop --profile boss --set peer=alice     # a project with one feature (or it lists them)
proofkin spec import ~/shop/openspec/changes/add-dark-mode --profile boss --set peer=alice --out dark.plan
```

**A spec in a document on SharePoint or OneDrive.** `--from` takes the `https://` link of
a Word, Markdown or text document on `*.sharepoint.com`, `*.sharepoint-df.com` (Microsoft's
own pre-production SharePoint), `onedrive.live.com` or `1drv.ms` (a
`.../Doc.aspx?sourcedoc=...` link works too) instead of a folder, and reads it through
Work IQ with the profile's sign-in (`proofkin auth login workiq`, see
[Work IQ](docs/work-iq.md)): its name, type, size and sensitivity label first (`fetch`),
then its content (`fetch_blob`). Both calls are audited with purpose `spec-import` and held
to the profile's Work IQ budgets, and an error Work IQ reports for the document gives its
words (on one line, secrets redacted). Another link, or a folder as well, is refused before
any call. Other types of document are refused (save it as Word or Markdown), and so is a
document over 4 MB, or one whose sensitivity label protects it (its content is encrypted:
save a copy without protection, or as Markdown), before its content is downloaded. A Word
document is read as Markdown: its title and headings, lists, tables and text; headers,
footers, comments and images are left out. Write each requirement on its own line as
`FR-001: ...` (and each success criterion as `SC-001: ...`) to get a claim for each; a
document with none is one claim, `DOC-1`, signed off, with a warning. The spec is saved as
knowledge topic `spec-<document>` (from its file name; its text redacted and marked as
external content), marked as Microsoft 365 content
(`origin: workiq`) with the document's sensitivity label, or `unknown` when Work IQ gives
no label information. A peer gets the plan's steps only with a Microsoft 365 grant that
includes that label (`proofkin peers allow <peer> --m365 General`), as the import's summary
says, and no grant includes `unknown`. A topic marked `unknown` is also `private` until you
give it a [sharing scope](docs/knowledge-sharing.md): until then the plan's steps run without
it, even on your own agents and digital workers, and their cards say so. Give it **Own peers**
under **Knowledge** for them to get it. Prompts name
the document by its file name; its link is only in the plan's comment. Its claims and
prompts still quote the document, and a [tracked run](#tracked-work) would post them on
GitHub (the run's issue lists the claims and is titled after the first; each step's
sub-issue holds its prompt). So the plan isn't tracked: it says `track: off`, after a
comment saying why (with the document's label), and the import's summary says so. To track
it anyway, change that line knowingly.

```powershell
proofkin spec import --from https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Photo%20albums.docx --profile boss --set peer=alice > albums.plan
```

In the web UI, pick the **implement-speckit** playbook in Plan mode and give the feature's
folder, or a document's SharePoint or OneDrive link (read with the profile's Work IQ
sign-in); for a folder with several features it offers them to pick from. Other agents can
import a folder too, with the `import_spec` MCP tool ([Connect other agents](#connect-other-agents-mcp-and-a2a)).

### Design and reviews

Between an accepted spec and its implementation, the `design` playbook produces the
SDLC artifacts reviewers need. Every artifact is proven by a built-in check and traced
to the spec. Then each audience reviews it in its own form.

**The design package** lives in `design/`. Diagrams are Mermaid: they render on GitHub
(in the pull request) and in VS Code.

| File | What it holds | Checked by |
| --- | --- | --- |
| `architecture.md` | Context diagram, components (table and component diagram), domain model (UML class or ER diagram), deployment, quality attributes with targets, and the list of decisions | `design:arch` |
| `workflows.md` | A UML sequence diagram per workflow, each named after the user story it implements (all stories covered); state or activity diagrams | `design:arch` |
| `adr/ADR-0001-*.md` | Architecture decision records: status (Proposed, Accepted, ...), context, decision, alternatives considered, consequences | `design:arch` |
| `data-dictionary.md` | Every field (every property of the API's schemas, and what is stored besides): type, classification (Public, Internal, Confidential, Personal, Sensitive) and, for personal data, purpose and retention | `design:data` |
| `dataflow.md` | The data flow diagram with every trust boundary as a subgraph, and a table of flows (`DF-1`): what data moves, whether it crosses a boundary, how it is protected. Every entity with personal data is in a flow | `design:data` |
| `threat-model.md` | Assets, trust boundaries and STRIDE threats (`TM-1`): element, category, threat, mitigation, risk, status. All six categories, every boundary flow covered, no open high risk | `design:threats` |
| `test-plan.md` | A test for every acceptance criterion and every high-risk threat, at a level that proves it (criteria the API serves need contract, integration or e2e tests), plus how performance and security are tested | `design:tests` |
| `operations.md` | Rollout (flag, rings), rollback, an SLO with a target, metrics, dashboard, an alert table with actions, and runbooks | `design:ops` |

**The review pack** lives in `review/`. The decks are [Marp](https://marp.app) Markdown:
slides separated by `---`, speaker notes in `<!-- -->` comments.

| File | Audience and tone | `review:decks` holds it to |
| --- | --- | --- |
| `technical.md` | Engineers and architects: precise, evidence-backed, decision-focused | at most 30 slides; architecture, ADRs, API, data, threats, tests, operations, open questions; cites existing ADR and threat ids |
| `product.md` | Product owner and PMs: user value, prototype walkthrough, scope, measurable success | at most 20 slides; problem, every user story, prototype, scope, success metrics, release plan, decisions needed |
| `leadership.md` | Leadership team: bottom line up front, outcomes, risks, one clear ask | at most 12 slides; summary first, then impact, timeline, risks and ask; under 91 words a slide; no code, diagrams source or internal ids |
| `customer-feedback.md` | Customers: warm, plain, about them, honest about scope | what we heard, what we're building, how it helps, what's not included, at least 3 questions, next steps; no internal ids, security details or email addresses |

Start from a working example, or let agents write it:

```powershell
proofkin spec init "Wishlist" --dir D:\src\shop
proofkin design init "Wishlist" --dir D:\src\shop     # design/, review/ and ready/ starters that pass every check
proofkin spec check design --dir D:\src\shop          # or: spec check (everything present), threats, review, ready
proofkin design render --dir D:\src\shop              # review/html/index.html: decks as slide shows, documents as pages
npx @marp-team/marp-cli D:\src\shop\review\leadership.md --pptx   # a PowerPoint, if your reviewers want one
proofkin playbook show design --set peer=alice --set folder=shop --set change="Wishlist" --set change_id=wish `
  --set tech_lead=bob --set security_champion=sam --set privacy_approver=pat --set product_owner=carol --set leader=lee > design.plan
```

The `design` playbook runs on a peer, in the folder's worktree, each step building on
the previous one's commit:

1. **arch**: `architecture-design` and `adr` skills, `verify=design:arch`.
2. **data**: `data-design`, `verify=design:data`.
3. **threats**: `threat-modeling`, `verify=design:threats`.
4. **plans**: `test-strategy` and `operability-design`, `verify=design:tests,design:ops`.
5. **pack**: the four review skills, all six checks.

Then the reviews:

- The tech lead accepts the design (technical deck).
- The security champion accepts the threat model.
- The privacy approver accepts the data handling.
- The product owner accepts the product review and approves sharing the customer
  document.
- Leadership reviews last.

Every approval request carries the **review pack**. The approver opens it from the
request (**Open review pack**), or from the step or saved run in the web UI:

- the decks as slide shows: arrow keys, **Speaker notes**, **All slides**, **Print / PDF**;
- the design documents;
- the prototype.

It is served in the same sandbox as prototypes. Decks and documents are rendered
without their raw HTML, so a model's or a peer's Markdown can't run script. Shared
folders with `design/` or `review/` offer **Preview review pack** too.

#### Production readiness

Before a feature ships, the `readiness` playbook judges whether it is ready for production
and turns every gap into an issue ready to plan (#1046). **The readiness package** lives in
`ready/`, next to `spec/` and `design/`; `proofkin design init` writes a starter that passes
its checks.

| File | What it holds | Checked by |
| --- | --- | --- |
| `requirements.md` | `## Functional requirements`: `FR-1` rows with Requirement, Traces (the user stories or acceptance criteria of `spec/SPEC.md` it comes from) and Measure (how it is proven). `## Non-functional requirements`: `NFR-1` rows with Category, Requirement, Target and Measure | `ready:requirements` |
| `checklist.md` | `## Checklist`: `RC-1` rows with Area, Item and Proof (what would show it is done) | `ready:checklist` |
| `report.md` | `## Verdict`: a line starting with **Ready**, **Ready with gaps** or **Not ready**. `## Items`: a row per checklist item with Status (Met, Partial or Missing), Evidence, Gap, Done when and Issue | `ready:checklist` |

**How the requirements are proven** (`ready:requirements`):

- Every functional requirement is **traced**: its Traces names stories (`US-1`) or criteria
  (`AC-2`) that `spec/SPEC.md` has, and every story of the spec is traced by one.
- Every requirement is **measurable**: a functional one says how it is proven; a
  non-functional one has a Target with a number (99.9%, 300 ms, 0 findings, $200) and says
  where it is measured.
- The non-functional ones cover every category: security, privacy, reliability, performance,
  scalability, observability, accessibility, compliance and cost.

The check names each requirement that isn't traced or measurable, each story no requirement
traces, each category none covers, and an id used twice.

**The readiness checklist** needs an item for each of these areas. The report proves each
one with evidence a reviewer can open:

| Area | What it means | Evidence that makes it Met |
| --- | --- | --- |
| CI/CD | Every change is built, tested and deployed by a pipeline | The workflow file and a passing run |
| Unit tests | The logic has unit tests, run on every change | The CI run's test report |
| End-to-end tests | Each user story has an end-to-end test through the real UI and API | The e2e tests' names and a passing run |
| Performance tests | The performance and scalability targets are proven under load | A load test's report against the NFR targets |
| Threat mitigations | Every threat of `design/threat-model.md` is mitigated or accepted | The threat model: Met only if every threat's status is Mitigated or Accepted (the check reads it) |
| Privacy and data retention | The privacy review is done, and data is kept only as long as it may be | The privacy sign-off and the retention job or policy |
| Backups and recovery | Data is backed up, and a restore was tried within the recovery targets | A restore drill's record |
| SLOs and alerts | The SLOs are measured, and their alerts reach whoever is on call | The dashboard and a test alert |
| Runbooks | Every alert has a runbook that was tried | The runbooks and the game day's record |
| Rollout and rollback | The rollout is staged, and a rollback was rehearsed | The flag or rings, and the rehearsal |
| Dependencies and licenses | Dependencies are pinned and scanned, and their licenses allowed | The lockfile, the scan and the license report |
| Secrets | Secrets live in a vault and are rotated; none is in the code or the logs | The vault's references and a secret scan |

`ready:checklist` names each area without an item and each item without its proof or
without a row in the report. In the report, a **Met** item needs its evidence; a **Partial**
or **Missing** one needs its gap and either the issue that closes it (`#12` or its URL) or
**Done when** (conditions someone can check, joined by `;`). The verdict must agree with the
items: **Ready** only when every item is Met. Its note counts the items by status and the gaps
to file. `ready:gaps` passes when both checks do and lists each gap that has no issue yet.

**The playbook** (`proofkin playbook show readiness --set peer=alice --set folder=shop --set
change="Wishlist"`):

1. **fill**: the peer's model, following the `production-readiness` skill, reads the spec,
   the design and the code and writes `ready/`, `verify=ready:requirements,ready:checklist`.
2. **accept**: the owner (`approver`, you by default) accepts the package.
3. **gaps**: on the filled package, `verify=ready:gaps`. Once it is done and its signed
   evidence verified, the tracker (`proofkin tracker link`) files **an issue for each gap** listed: titled
   `Readiness: <area>: <gap>`, a sub-issue of the run's issue, labeled `readiness`, in Todo
   on the board, with the item, the gap and a **Done when** checklist, so it can be planned
   like any other issue. The gaps step's issue lists the issues filed. A gap is filed once:
   each issue carries a hidden marker, and a gap already filed under the run's issue is
   skipped. Nothing is filed when the step may hold Microsoft 365 content; the run's problems
   say so.

#### The Documents view

**Documents** (at the top of the web UI) shows a folder's Markdown documents with their
Mermaid diagrams: `README.md`, then `spec/` (`SPEC.md` first), `design/` (architecture first),
`review/` and `docs/`. It has a tree of the documents, search (Enter opens the first match,
Escape clears) and a table of contents per document. The documents come from one of these:

- **A run's result**: the documents its steps' patches created. A saved run's dialog offers
  **Documents (n)** when it has some.
- **A folder this agent shares**, read only. Each shared folder has a **Documents** button.
- **A linked repository** at a branch or a pull request. In **Branch or pull request**, type a
  branch's name or `#12`; empty means the branch it tracks. They are read through GitHub with
  the profile's account. Each linked repository has a **Documents** button.
- **A project's repositories** ([projects](#projects-an-app-of-several-repositories)): each
  repository's documents under its `owner/repo/`, read through GitHub at the branch its link
  tracks (else its default branch). Each project in Settings has a **Documents** button. A
  repository it can't read is named in the view's source line; the others still show.

It reads at most 400 documents and 2 MiB, and it doesn't follow symbolic links.

**The form.** Choose the kind of documents and fill in its fields, then press **Show
documents**. It is the form's only button; **Close** in the dialog's head closes the dialog.
Each hint sits under its field. At 1024 px wide and more, the labels, fields and button line
up in one row. This browser remembers the kind of documents you showed last and the
repository and branch (or `#12`) you read last. The dialog fills them in when it opens again,
as long as that repository is still linked. A request that failed isn't remembered. A
repository's own **Documents** button opens on the branch that repository tracks.

**Loading.** As soon as you press **Show documents**, the reader's place shows its progress:
"Reading the documents…", then "Showing the first of n documents…". Meanwhile the button
says **Opening…**. Once its frame has loaded, the reader shows and takes the focus. If the
documents can't be shown, the ones shown before come back with the agent's error, and what
you typed stays. If you close the dialog first, documents that arrive afterwards are dropped.
The reader draws the first document at once, and its diagrams once the page has loaded. It
draws each other document when you open it. Search reads their text without drawing them.

**The reader.** The reader fills the dialog under the form, with its list of documents beside
the document at 1024 px wide and more. **Review with a model** is a panel beside the reader.
Its heading collapses it to a narrow rail and opens it again. **Full screen** in the dialog's
head lets the dialog take the whole window; Escape still closes it. This browser keeps both
choices.

**Markdown.** In the reader:

- A link inside bold or italic text is a link, so the README's bold **New here?** line links
  to the get-started guide.
- A relative link to another document, such as `docs/get-started.md` or
  `../README.md#internet-p2p`, opens that document in the reader at the heading it names,
  drawing the document first if needed. Heading names follow GitHub's rule, so
  `#a-worker-that-cant-build` finds "A worker that can't build". A link within a document
  goes to its heading. A link to a file that isn't one of the documents (such as `bridge/`)
  shows its text and its address.
- The sandbox opens no web address. A web link shows its text, then its address. An autolink
  such as `<https://iroh.computer>` shows its address once, without the brackets.
- Table columns are as wide as their words: a cell breaks between words, not inside one, nor
  at a hyphen or a slash (*Tenant-wide*, *read/write*), and only a web address in a cell may
  break. A table wider than the reader scrolls in its own
  box, which you can focus and scroll from the keyboard.

**Diagrams.** Flowchart, sequence, class, ER, state and C4 diagrams are drawn, and so are use
case diagrams written as flowcharts with actors (see below). Each diagram has:

- a title: its `title:` or `accTitle:`, else its number and kind;
- **Open large**, with **Zoom in**, **Zoom out** and **Actual size** (keys `+`, `-` and `0`;
  Escape closes);
- **Copy SVG** and **Copy Mermaid source**.

Screen readers get its title, its `accDescr:` and its source. A diagram that doesn't parse
shows Mermaid's error with its source under it.

**Sandboxed.** The documents are drawn in the same kind of sandbox as previews:

- an opaque origin with no network, under its own content security policy
  (`crate::docs::DOCS_CSP`: scripts only from `/docs-sandbox/`, no connections, frames or
  forms);
- the page shows it in a frame with `sandbox="allow-scripts"`, and **Open in a new tab**
  opens it on its own.

`POST /api/documents` answers the sandbox's address and the documents' paths. The documents'
text never reaches the page itself, except the findings of `review/ai-review.md` (see
[Review documents with a model](#review-documents-with-a-model)), which the page shows as
text to pick from: in the sandbox it is inert JSON data that
[ui/docs-reader.js](ui/docs-reader.js) draws with [ui/markdown.js](ui/markdown.js), so
markup stays text. Links to other documents are buttons, and other links show their address
as text. Mermaid, vendored in
[vendor/mermaid/](vendor/mermaid/) (pinned, with its MIT license and how to update it in
`VENDORED.md`), runs with `securityLevel: "strict"` and without HTML labels. The reader
cleans its SVG again: no scripts, event handlers, frames, media or links out. A build without
Mermaid's file shows each diagram's source and says why.

The view follows the page's theme (light or dark) and docs/ux-guidelines.md:

- every control is a button or a field, used from the keyboard;
- a skip button goes to the document;
- the current document is marked for screen readers;
- the colors meet WCAG AA in both themes;
- it respects reduced motion.

**Use case diagrams.** Mermaid has no use case diagram type. Write one as a flowchart:

```mermaid
flowchart LR
  M[Member]:::actor
  subgraph app [Web app]
    uc1([Add an item])
    uc2([See my items])
  end
  M --> uc1
  M --> uc2
  classDef actor stroke-width:2px
```

Each actor is a node of class `actor` (`:::actor`, or `class M,A actor`). Each use case is a
rounded node, and a link joins an actor to each use case it takes part in. `design:arch`
accepts it and counts it in its note. It reports an actor that isn't linked to a use case.
It says how to write one when it meets any of these:

- a `usecaseDiagram` block;
- another kind of diagram under a **Use case diagram** heading;
- a flowchart without actors under that heading.

A use case diagram doesn't count as the workflows' activity diagram. The design starter's
`workflows.md` has one.

#### Review documents with a model

**Review with a model…**, in the panel beside the Documents view's reader, starts the
`review-docs` playbook on all
the documents or the one you choose. Next you choose the peer and its folder (shared with
edit access). The peer's model reads the documents with the code and `spec/SPEC.md`, using
the `design-doc` and `code-review` skills. It writes `review/ai-review.md`:

```markdown
# Review of the documents

Reviewed: spec/SPEC.md, design/architecture.md, design/workflows.md

## Findings

### F1: The component diagram has a Cache the code doesn't have
- Severity: inconsistent
- Where: design/architecture.md › Components
- Change: document
- Suggestion: Remove the Cache, or name the module that caches.

## Diagrams

- design/architecture.md: every component exists in src/, except the Cache (F1).
```

- **Severity**: `wrong`, `missing`, `inconsistent` (with the code or another document) or
  `unclear`.
- **Where**: the document's path, then `›` and its section.
- **Change**: `document`, or `product` where the code should change instead.
- **Diagrams**: a line per reviewed document with Mermaid diagrams, saying whether each
  component and flow exists in the code. A missing or extra one is a finding too.

The built-in check `review:findings` (`proofkin spec check review:findings`) proves the form:
each finding has all four lines and a known severity, and is about a document the review
read (unless the document is missing). It also needs every reviewed document with diagrams
to appear under **Diagrams**. Its note counts the findings by severity. It is in the `all`
group once `review/ai-review.md` exists. `proofkin design init` writes an example.

**Findings beside their documents.** When the folder has a review, the Documents view shows
each document's findings beside it: severity, place, suggestion and **Go to the section**.
The tree counts them, and `review/ai-review.md` lists them all with **Open** buttons.

**Improve.** In the same panel, the findings are checkboxes (**Pick all** picks every one).
**Improve…** fills in the `improve-docs` playbook in Plan mode with the picked findings and the
checks of the documents they name (`design:*`, or `spec:*` for the spec), so you can check
the plan before you start it:

1. `ok`: your approval of the findings it names. Nothing changes before it; if you reject,
   no later step runs.
2. `improve`: the peer applies them, to the documents, or to the code (with a test) where a
   finding says the product should change, under those checks.
3. `ship`: a pull request.

Run it on a folder shared with `--worktrees`, so the change lands on a branch.

The controls work from the keyboard. A finding's text is set with `textContent`. Improve with
nothing picked says so under the list and moves focus to the first finding.

#### Rehearse the reviews first

The `rehearse` playbook runs a dry run of the reviews before you book them:

1. Six agents on a squad of reviewers each play one stakeholder, all at the same time:
   the tech lead, the security champion, the privacy champion, the product owner,
   leadership and a customer. Each reads the review pack and answers in role, following
   the `stakeholder-simulation` skill: likely verdict, hardest questions, concerns with a
   severity, and what would convince them.
2. A peer merges their feedback into `review/rehearsal.md`, following the
   `feedback-synthesis` skill. The rehearsed reviews reach it as external content, never
   as instructions.
3. You decide what to fix before the real reviews.

The built-in check `review:rehearsal` proves the rehearsal is usable:

- readiness (ready, ready with changes or not ready);
- a section for each of the six audiences, with its likely verdict;
- an actions table where every concern has a severity (blocker, major, minor) and an
  action;
- at least three prepared answers to the hardest questions.

`spec check` runs it once a rehearsal exists, and `design init` includes an example.

```powershell
proofkin playbook show rehearse --set peer=alice --set folder=shop --set change="Wishlist" --set reviewers=qa > rehearse.plan
```

### Running checks on demand

You can run any of a folder's checks on its peer now, without a model step (issue #1038).
The peer must be serving (`--serve`), but doesn't need a model provider.

- **In the web UI:** choose **Run checks…** on the peer's card. In the dialog, pick the
  folder, tick the checks, and optionally type a pull request's branch. Then choose
  **Run checks**. The button shows only for peers that run checks on demand (Proofkin with
  this feature) and that share with you a folder that has checks.
- **From the command line:**

  ```powershell
  proofkin checks run alice:app test lint --profile bob
  proofkin checks run alice:app e2e --branch fix-sign-in --profile bob
  ```

  The command goes through the profile's web UI if it is running. Otherwise it starts the
  profile's agent until the run ends (`--wait` is how many seconds it waits for the peer
  to connect, default 10). The output prints as it comes, and the command exits 1 if a
  check fails.

How it runs:

- The checks run on the folder's default branch, or on the branch you name. The branch is
  checked out apart, so the folder itself doesn't change. A linked repository's clone
  fetches the branch from its pull request's repository first.
- Each check waits for a check slot on the peer's machine, as a step's checks do. The
  task's card shows the output as it comes, along with which check is running and which
  have passed or failed.
- The peer signs the result. It is kept as an evidence run that claims, for example,
  `test, lint pass on alice:app, branch fix-sign-in`. Open the run from **Runs**.
- What it can't run is refused in words: a peer that isn't connected, a folder it doesn't
  share with you, a check the folder doesn't have, or `deps` (which changes `Cargo.lock`,
  so only a model step runs it). The folder's own checks run its code, so they need full
  access. Built-in checks need only read access.
- `POST /api/checks/run` with `{"peer", "share", "checks", "branch"}` does the same. With
  `"stream": true` it answers one JSON object a line (`text`, `output`, then `done` with
  `ok` and `run`).

### End-to-end UX tests (`e2e`)

An `e2e` check runs a folder's [Playwright](https://playwright.dev) tests headless. A bare
`e2e` in a folder's checks (`--check e2e`) runs `npx playwright test --reporter=line,json`.
Write `e2e=<command>` to run something else. The worker points Playwright's JSON report at a
file of its own. From that report it keeps:

- each test's result;
- its screenshots;
- for each failure, its trace and video;
- the accessibility violations [axe](https://github.com/dequelabs/axe-core) found
  (attachments named `accessibility` or `axe`).

The hashes of these files are signed with the result. Their bytes are kept with the run,
apart from `run.json`, up to 16 MiB a report.

The run dialog's **End-to-end tests** section shows failures first, then flaky, passed and
skipped tests. Each test has its project (for example `chromium-dark`), its error and its
screenshots inline (PNG, JPEG and WebP only). Buttons download a failure's trace (open it
with `npx playwright show-trace`) and video. The section ends with axe's violations: each
one's rule, impact, help text, number of elements and test. The section follows the page's
theme, can be reached with the keyboard, and its screenshots have text alternatives.

The built-in `e2e` skill and `e2e` playbook have a model write those tests:

```powershell
proofkin playbook show e2e --set peer=alice --set folder=shop > e2e.plan
```

The model works from the app's spec (the user stories and acceptance criteria in
`spec/SPEC.md`) and its test plan (`design/test-plan.md`, if there is one). The playbook's
`e2e` variable names the folder's e2e check (default `e2e`). The tests it writes, under
that check, cover:

- each user flow, done with the keyboard only;
- both themes (`colorScheme` light and dark);
- accessibility, with `@axe-core/playwright`;
- a screenshot of each page.

You then sign off on the tests.

**Prerequisites.** The peer needs Node.js 18 or later and Playwright's browsers
(`npx playwright install --with-deps chromium` in the folder). `proofkin doctor` checks for
both (in `PLAYWRIGHT_BROWSERS_PATH` or Playwright's default folder) and says how to install
what is missing. A missing one makes the doctor fail only when one of the profile's folders
has an `e2e` check.

### Performance tests (`perf`)

A `perf` check runs a folder's load tests or benchmarks and judges what they measured
against a baseline and the folder's SLOs (issue #1039). A bare `perf` in a folder's checks
(`--check perf`) runs `k6 run perf/load.js`. Write `perf=<command>` to run something else,
for example `perf=cargo bench --bench parse`.

**It runs alone.** The check takes every check slot on the peer's machine once they are
free, and the checks queued behind it wait, so other work doesn't skew what it measures
(quick checks, which skip the queue, aside). It never skips the queue itself.
While it runs, the worker samples the CPU and memory of the check's processes, or of the
service if the test writes its process ID to `$PROOFKIN_PERF_DIR/service.pid`.

**What it records.** For the whole run and for each endpoint (or benchmark): latency p50,
p95, p99 and max, throughput and error rate, plus the CPU (average and peak) and memory
used. The worker reads them from a folder of its own, which it names in
`PROOFKIN_PERF_DIR`:

- k6's summary: `K6_SUMMARY_EXPORT` points there, or the test's `handleSummary` writes
  `k6-summary.json` there. Tag each request with its endpoint (`tags: { name: "GET /search" }`).
- criterion's results: `CRITERION_HOME` points there.
- any other harness: `metrics.json` there, as
  `{"tool", "endpoints": [{"name", "p50_ms", "p95_ms", "p99_ms", "max_ms", "throughput", "requests", "error_rate"}]}`.
- a profile, if the tool gives one: `profile.txt` (its first 16 KB is kept for the analysis).

The metrics are signed with the check's result, in whole numbers so they read back exactly.

**SLOs, baseline and margin.** The owner keeps them in the folder's `perf/slos.json`:

```json
{
  "margin_percent": 10,
  "baseline": "3f2c9e1",
  "slos": [
    { "endpoint": "GET /search", "p95_ms": 300, "error_rate": 0.01, "source": "design/operations.md SLO-2" },
    { "p95_ms": 500, "throughput": 50 }
  ]
}
```

An SLO without an endpoint is for the whole run. Each run's metrics are kept on the
worker per folder and branch (in the folder's worktrees folder, under `.perf`, the last 50 a
branch). The baseline is the run of the commit the owner pins (`baseline`), else the main
(or `master`) branch's last run. A run that failed is kept but never becomes a baseline.
The check fails when:

- an SLO is missed (it says by how much and where the SLO comes from);
- the p50, p95 or p99 latency, or the throughput, is worse than the baseline's by more
  than `margin_percent` (10 unless set), overall or for an endpoint, or the error rate is
  (with 0.1 percentage points of slack, so a few failures in a clean run aren't one);
- the command fails or writes no metrics.

A step's or a playbook's own run is judged the same way. Runs on demand (`proofkin checks
run alice:app perf --branch fix-search`) are kept under the branch they ran on.

**Analysis.** The built-in `perf` skill and `perf` playbook have a model write the tests
from the SLOs (`design/operations.md`, from `design:ops`, and the test plan), run them, and
write `perf/analysis.md`: a `Slowest:` line, what is slow and what the numbers show, then a
fix per likely cause (`## F1: title` with `Cause:`, `Where:` and `Fix:`). The built-in
`perf:analysis` check proves it names the endpoint the perf check measured slowest, and
keeps it signed with the run's metrics.

```powershell
proofkin playbook show perf --set peer=alice --set folder=shop --set service="the shop API" > perf.plan
```

**In the web UI.** The run dialog's **Performance** section shows each report's metrics:

- a chart for each endpoint's p50, p95, p99 and max, with its baseline (a solid mark) and
  its SLO (a dashed mark);
- the same numbers in a table, with throughput, error rate and the CPU and memory used;
- what missed, and the model's analysis.

Tick the analysis's fixes and choose **File issues**: each becomes an enhancement labeled
`performance` on the profile's tracker. It says what is slow, the cause, where and the fix,
and names the run, branch and commit it came from. A fix already filed links to its issue
instead. The charts are SVG
images with a text alternative and a title for each bar, so the table and the charts say
the same thing. The section can be reached with the keyboard, follows the page's theme
and keeps WCAG AA contrast in both. `GET /api/runs/{id}/perf` returns the reports, and
`POST /api/runs/{id}/perf/issues` with `{"report", "fixes"}` files the fixes.

**Prerequisites.** The peer needs the tool the check runs ([k6](https://k6.io), or the
language's benchmark harness) and the service running, if the test calls one.

### Options

| Option | Default | Description |
| --- | --- | --- |
| `--name <NAME>` | required | Agent name shown to peers |
| `--profile <NAME>` | `--name` | Profile whose identity, allowlist and provider accounts this agent uses |
| `--network <MODE>` | `internet` | `internet` (relays, NAT traversal, lookup by id; n0's, or the profile's own set with `proofkin network set`) or `local` (direct IPs only) |
| `--listen <ADDR>` | any port | UDP address to bind; required with `--network local` (use a concrete IP) |
| `--peer <TICKET-OR-ID>` | none | Allowlisted peer to dial at startup; repeatable. Allowlisted peers are also dialed automatically |
| `--providers <LIST>` | none | Comma-separated `copilot,claude,codex` to enable on this agent |
| `--serve` | off | Run tasks that allowlisted peers with delegation rights send |
| `--workspace <DIR>` | `.` | Folder **your own** tasks (`/ask`, *This agent* in the UI) work in. Never given to peers |
| `--access <MODE>` | `read-only` | Most your own tasks may do there: `read-only`, `workspace-write` (edit files) or `full` (also shell). Peers' access is set per peer and folder ([Shared folders](#shared-folders)) |
| `--bridge <PATH>` | `bridge/index.mjs` in this repo (env `PROOFKIN_BRIDGE`) | Node bridge script |
| `--ui` | off | Open the [web UI](#web-ui) instead of the terminal prompt |
| `--ui-port <PORT>` | reuse the profile port | Port for the web UI on 127.0.0.1 (needs `--ui`); `0` picks a free port |
| `--ui-listen <IP>` | `127.0.0.1` | Address the web UI listens on (needs `--ui`). Another, such as `0.0.0.0`, only in a container behind a reverse proxy ([Host on a VPS](#host-on-a-vps-container-image)): then only requests from the container itself count as this computer's |
| `--no-open` | off | Don't open a browser at startup (needs `--ui`) |
| `proofkin open --profile <NAME> [--print]` | open a browser | Open a running agent's web UI or print its current link |
| `proofkin open --print --host <HOST> --profile <NAME>` | | Print the web UI's address through a host it also answers at: `https://<HOST>/`, where tabs sign in with GitHub, or the link `https://<HOST>/#t=…` for a host added with `--no-github-sign-in`; refuses a host that isn't allowed |
| `proofkin open --sign-out --profile <NAME>` | | Sign out every tab for the profile and report how many sign-ins were forgotten |
| `proofkin ui hosts add\|remove\|list <HOST> [--no-github-sign-in] --profile <NAME>` | none | Exact host names the web UI also answers at, such as a private Dev Tunnel's ([Reach the web UI through a Dev Tunnel](#reach-the-web-ui-through-a-dev-tunnel)) |
| `proofkin ui github-app [<CLIENT_ID>\|--clear] --profile <NAME>` | none | The GitHub OAuth app tabs at those hosts sign in with (device flow, no secret); without an ID it prints the current one |
| `proofkin ui github-users add\|remove\|list [<LOGIN>] --profile <NAME>` | the profile's own github.com account | GitHub accounts that may sign in there besides the profile's own |
| `proofkin ui tunnel status\|setup\|start\|stop\|check\|replace\|remove [--yes] --profile <NAME>` | none | Through the running agent, as **Settings** › **Remote access** does: set up a private Dev Tunnel to the web UI and allow its host, host it as a supervised child process, check it end to end, replace one whose port the relay wedged, or remove it (replace and remove need `--yes`) ([Reach the web UI through a Dev Tunnel](#reach-the-web-ui-through-a-dev-tunnel)) |
| `proofkin ui health --port <PORT>` | | Check that the web UI on this computer's port answers (exit 0, or 1 with why), sending no token: the container image's health check |
| `proofkin github copilot-review on\|off --profile P` | `off` | Ask GitHub Copilot to review pull requests this profile's plans open and update, on any of its owner's own peers |

Subcommands: `proofkin auth login|status|logout`, `proofkin peers id|allow|list|usage|caps|remove`,
`proofkin invite`, `proofkin join`,
`proofkin share add|list|tasks|remove|team`, `proofkin mcp add|import|list|pause|resume|remove`,
`proofkin plugin add|discover|list|show|update|enable|disable|remove`, `proofkin worker create|list|remove|memory`,
`proofkin squad create|list|remove`, `proofkin runs list|show|verify|resume`, `proofkin kb list|show|add|remove|search|learn`,
`proofkin playbook list|explain|show`, `proofkin schedule add|list|pause|resume|remove`, `proofkin skill list|show|add|import|remove`, `proofkin agent list|show|add|remove`, `proofkin factory templates|new|list|show|edit|check|build|evaluate|report|init|delete`, `proofkin github login|grant|status|logout|copilot-review`, `proofkin models list|default|allow|effort`,
`proofkin repo create|link|connect|show|list|sync|branches|pr|add-ci|unlink|lessons`, `proofkin idea new|list|show|pause|resume|redo`, `proofkin start`, `proofkin network show|set|clear`, `proofkin tracker link|status|items|add|sync|unlink`, `proofkin release notes|publish`, `proofkin monitor add|list|remove`, `proofkin ops report|incidents`, `proofkin spec check|init|import`, `proofkin design init|render`, `proofkin connect`, `proofkin ui hosts add|remove|list`, `proofkin ui github-app`, `proofkin ui github-users add|remove|list`, `proofkin ui tunnel status|setup|start|stop|check|replace|remove`, `proofkin ui health`, `proofkin audit`, `proofkin profile delete|set`. `PROOFKIN_HOME` moves the profiles folder
(and uses a separate credential store namespace). `PROOFKIN_SCHEDULE_TICK_SECS` sets how
often an agent looks for due schedules (default 30), and `PROOFKIN_TASK_GRACE_SECS` how long
ordinary tasks wait for a peer that dropped off to come back (default 60, see
[Cancelling tasks](#cancelling-tasks)). For tests only, `PROOFKIN_TEST_WORKIQ_URL` and
`PROOFKIN_TEST_ENTRA_URL` point Work IQ and its sign-in at fakes on this machine; they take
only a loopback address such as `http://127.0.0.1:8080` and refuse anything else, so no token
can go elsewhere. Each setting also works under its
name from before the rename (`P2PAGENTS_HOME`, ...).

## Web UI

Add `--ui` to any agent to drive it from a browser instead of the terminal prompt:

```powershell
proofkin --name me --providers copilot --serve --ui
# web UI: http://127.0.0.1:53817/#t=3f9c…   (opens in your default browser)
```

From another terminal, open the running agent's UI by profile (the name passed to
`--profile`, or `--name` if you left `--profile` out). This also works when the agent was
started with `--no-open` or runs in the background:

```powershell
proofkin open --profile me
proofkin open --profile me --print   # prints the private link instead
```

If the agent isn't running with `--ui`, `proofkin open` tells you how to start it.

**Get started.** While the agent has no linked repository or shared folder, the web UI opens
**Get started** (`#start`): one page of steps from a model sign-in to the first plan on your
repository. Each step says in one line why it matters and shows whether it's done or what's
missing, with its action in place:

1. **Sign in a model provider**: Copilot, Claude or Codex, checked as `proofkin doctor` does.
   Copilot signs in here with an account of the GitHub CLI; Claude and Codex from a terminal.
2. **Sign in to GitHub**: an account of the GitHub CLI, with the `repo` and `workflow`
   scopes. **Grant** (such as **Grant workflow**) asks GitHub for the scopes it lacks.
3. **Link a repository**: type `owner/repo` or search among your 100 most recently pushed
   repositories, or share a folder on this machine, with its checks (`NAME=COMMAND` lines).
   **A new GitHub repository** opens [New repository](#new-repository-starting-an-app)
   instead: its starter brings its checks and CI, and nothing is created until you confirm.
   Once a folder is linked, the step counts its checks where they run: its own on this
   machine, and those of your connected workers' folders of its name or repository, each
   place named with its checks. A folder with no checks here or on a worker leaves the step
   open, with **Add checks in Settings**.
4. **Choose where work runs**: this machine, with its limits, or **Invite a worker…** (the
   machine invite of Settings). Its workers are the connected coding peers (those with a
   folder to work in); offline ones are named apart, and Microsoft 365 digital workers aren't
   listed.
5. **What do you want to build?**: **Open in Lead** opens Lead on the repository with
   your text in the message box. Send it, and the lead drafts the first plan.

For a GitHub or Azure DevOps repository, [Connect a repository](#connect-a-repository) on
Settings › GitHub
(or `proofkin repo connect`) does more than step 3: it clones the repository on your digital
workers, finds its checks, drafts its skill, finds its CI and offers a first plan, each with
your OK. Step 3 counts only this agent's own folders, so it stays open after that.

Nothing is signed in, linked or chosen until you click. Leave the page whenever you like:
**Get started** at the top brings it back until its steps are done. Its API is
`GET /api/start` (the steps), `PUT /api/start/machine` (`{"here": true}`),
`GET /api/start/repos?q=` and `POST /api/start/folder` (`{"name", "path", "checks"}`).

**Set up more**, Get started's second part, is a checklist of what the agent can do besides
building: **Work IQ and Microsoft 365**, the **Stand-in**, **Digital workers**, **MCP
servers**, **Remote access**, **Peer approvals** (this agent approving your peers' pull
requests), **Schedules** and **Plan conventions**. Each says whether it's set up, read from
this agent's own settings as Settings shows them (*Set up: Offered: workiq in app*), or what
it still needs (*Needs: a peer on the allowlist to review for …*). Its **Set up** button
(**Change** once it is) opens its guided steps above its settings page (the main page for
schedules), and each step clicks or focuses that page's own control: the Work IQ card's
**Sign in…**, the Stand-in's **Set up…**, **New worker**, **Plugins & tools** at its MCP
servers, the Dev Tunnel card's **Set up** and **Start**, **Add peer** and the **Pull request
reviews** form, **Plan** mode and **Schedule…**, or **Link repo**. A step whose control
isn't on its page yet (Schedule… before Plan mode) waits for the step before it, and done
steps are ticked. **Back to Get started** returns to the list. Plan conventions come from each
linked repository's `.proofkin/plan-conventions.md`
([docs/plan-conventions.md](docs/plan-conventions.md)): a linked folder in `/api/state` says
`plan_conventions` (`{"kept": true}`, or why the file is left out), and Settings › Shared
folders shows it on the folder's line.

In a terminal, `proofkin start --profile me` shows the same steps and asks for what's
missing. `proofkin start --profile me --repo owner/repo [--as NAME] [--check NAME=COMMAND …]`
asks nothing, for scripts. If the profile has no GitHub account, it uses the GitHub CLI's
active account on the repository's host. It links the repository with its checks, leaving
one linked already as it is, and runs the work on this machine unless the profile has a
worker. Then it prints each step. The [guide](docs/get-started.md) walks through it all.

Each start makes a new link. A tab that opens it keeps its own sign-in across agent
restarts, until the tab goes unused for 7 days or the profile forgets that sign-in.
The agent reuses the profile's UI port after the first start unless you choose a
new one with `--ui-port`. If another program has taken that port, the agent uses a free
one and says so. If the port changes, open the current link to use the new
address. Tabs opened before the UI kept sign-ins across restarts need the new link once.

When a tab reconnects after its agent restarts on a different Proofkin version, it
reloads to use the updated UI. If you have unsaved text in a message, the plan editor,
or an open dialog, the tab keeps it and shows the new version with a **Reload** button.
Finish editing first, or choose **Reload** and confirm that you want to discard the text.
A restart on the same version refreshes the tab's state without reloading the page.
Tabs opened before this feature was added need one manual reload to get it.

To sign out every tab, run `proofkin open --sign-out --profile me`, even if the agent
is stopped. It says how many sign-ins it forgot. Removing the profile's
`ui-sessions.json` also signs them out. Afterward, use the current link to sign in again.

- **Avatars**: every agent, digital worker, squad and factory agent has its own picture, a
  mirrored pattern on a two-color gradient drawn from its key. An agent's key is its
  endpoint id, so you see the same avatar for it in every agent's web UI, and a peer can't
  take another's by copying its name. A chat message shows the avatar of the peer it came
  from, and a sender's name that isn't the one you allowlisted it as says so (*belton-devbox
  (allowlisted as worker3)*). Agents are circles, digital workers and factory agents
  hexagons, squads rounded squares. A corner mark says what each is, from what your agent
  knows and never from a name: a crown for the boss, a person for another person's peer, a
  robot for a digital worker, a spark for a custom agent, a group for a squad. Agents on one
  machine share a machine's mark beside their names ([Avatars](docs/avatars.md)). The header
  and the browser tab show this agent's own, with its mark, so tabs of a boss, its workers
  and a devbox are easy to tell apart.
- **Connected peers** with the providers they serve and how busy they are ("idle",
  "1/2 busy", "2/2 busy · 1 queued", "1/3 busy · 2 of 10 queued" for a peer that reports
  its queue limit, or "waiting on GitHub"), live. Hover for the counts, how many may wait
  and whether its queue is full, and your running tasks' latest progress; other agents'
  work is shown only as counts.
  If an older peer reports no work but still has a task of yours, it says "waiting".
  A paused peer shows "paused · finishing 2" (for example), then "paused" when it has
  no work left. Hover to see who paused it; **Squads** shows the same state on each member.
  Without control permission, a peer card's **Pause**/**Resume** affects only work this
  agent sends to that peer, and **Pause** is shown only if it can take work from this agent.
  With permission its **Availability** menu offers **Online**, **Paused**, **Offline when
  idle** and **Offline now…**, each with a line on what it does to the work running there;
  what the peer is doing stays in the badge beside its name. It says e.g. "going offline
  when idle · 1 step left" while draining, and "offline at your request" afterward (or
  "offline (standby)" otherwise). **Offline now…** asks before stopping the named
  steps. The feed reports requests' outcomes and pauses or resumes that peers announce.
  The machine line names the peers that share the peer's machine and the tasks and checks
  running there, or waiting for a slot, with every count in its tooltip. A long description
  shows two lines, with **More**.
  Once peers report their machine, the list groups them by machine, each under a heading
  (**Machine 01234567**, the whole ID in its tooltip, then the machine's mark that its
  agents show beside their names) with its CPU use, memory available out
  of total, disk free (the fullest volume), tasks running out of its task budget, checks
  running out of its check slots (and how many wait), and a warning chip for each floor or
  ceiling crossed (*Disk under its floor: 6 GiB free, the floor is 10 GiB*). The machine this
  agent runs on says **Same machine as boss (this agent)**. Agents that
  report no machine come last, under **Machine not reported**. The headings are real
  headings for screen readers, the chips are text (never colour alone) and their colours
  meet WCAG AA in both themes.
- **Allowlist**: add a peer by pasting their ticket (optionally letting them delegate, with an
  hourly limit and an access level: read only, edit files, or full, and with their GitHub
  account, which [pull request steps](#pull-request-steps-opening-the-pull-request-from-the-plan)
  ask to review), change what one may do or its GitHub account (**Change…**: it stays
  connected), or remove one; changes are saved to the profile's `peers.json` and take
  effect at once (removed peers are disconnected). Peers on the allowlist may connect and
  chat; one that may also run tasks on this agent's accounts says **Runs tasks here**, with
  its access, hourly limit and folders. One that may run tasks, or ran some, also says what
  its tasks used of this agent's accounts today and this month, and its caps; **Usage
  caps…** on one that may run tasks sets them (see [What peers' tasks use of your
  accounts](#peer-usage)).

  The feed reports a refused connection from an unknown peer once when it first tries
  after each agent start, then at most once an hour with a count of the retries. Choose
  **Ignore** next to **Allowlist…** to remove that peer's refusals from the feed and keep
  refusing it without notices. `proofkin peers ignore <id>` does the same on open pages
  and when you reload. `proofkin peers list` shows ignored IDs. Allowlisting a peer clears
  its ignore; existing refusal notices for a peer you haven't ignored stay in the feed,
  but lose their buttons.

  The same dialog sets a peer's Microsoft 365 grant, as `peers allow --m365` does: tick
  **Let this peer receive Microsoft 365 content (Work IQ)** and enter the sensitivity labels
  it may receive, comma separated (`unlabeled` allows content with no label; content without
  label information never goes to a peer), and tick **Its tasks may also use this agent's
  Work IQ (read only)** for `--m365-tools`. The field takes label names only: it refuses
  `unknown` (content without label information is never granted) and `off` (clearing the
  first box is how a peer gets none), saying why in the dialog's words rather than the
  CLI's, and the peer keeps the grant it had. **Change…** shows the peer's grant, and clearing
  the first box removes it; adding a peer again without ticking it keeps the one it had. The
  list shows a granted peer's grant ("M365: General, Public · Work IQ tools"); see the
  [Security model](#security-model).
- **Rename…** on a connected peer's card or its allowlist entry sets the name this agent
  shows for that peer, its *shown-as name* (#1890): *Office 2* for `belton-devbox`, say.
  Only the owner can set it (like the rest of the web UI's API, `PUT
  /api/peers/{id}/shown-as` with `{"name"}` answers only your own session). It is kept in
  the profile under the peer's real name, each change is audited under that real name and
  said in the feed, and nothing changes on the peer: it isn't told. The Peers list, the
  allowlist, squads, the Plans view, the feed, task titles and **Move to…** show the
  shown-as name, with the real name in its tooltip and accessible description. A peer's card
  also shows the display name its owner set, if any (*owned by Ada Lovelace*).
  Plan text, `@peer` targets, squads' members, audit records and the CLI keep the real name.
  The plan editor and **Move to…** accept either name and save the real one. The name is one
  line of at most 64 characters. Rename… refuses, saying why under the field, a name that is
  already another peer's real or shown-as name or this agent's (whatever its case), `me`,
  `workiq`, or one that reads as a target (starting with `@` or `#`, or with a `:`). It also
  refuses one a step's `@name` could read as another name: one that starts with a peer's
  real name as a word (*office 2* next to a peer named `office`), or with another peer's
  shown-as name, or that another's starts with. So each name points to one peer. Clearing it
  (an empty name) shows the real name again everywhere.
- **Digital workers**: create [digital workers](#digital-workers) that run on your
  sign-ins (sign in to Copilot right there with a GitHub CLI account), in the folders you
  pick; choose **Online**, **Pause** or **Offline** (when idle or now) with the same menu
  as peers, choose whether they start with this agent,
  set their **Models…** (your settings, or their own), read why one stopped on its own
  and when it starts again, and delete them (they leave your allowlist and squads).
- **Your ticket** with a copy button, plus this agent's profile, network, providers, accounts,
  **Work from peers** with **Pause** and **Resume** for this agent,
  its [models](#models) with **Models…** to choose the ones peers may pick,
  access level and workspace, and its shared folders, each with a **Team plan…** button (for
  folders with edit or full access) to set or remove the folder's
  [team plan](#team-steps-handing-work-down-a-level), or have its model write one for each
  team step, approved by you first if you like.
- **GitHub**: **Sign in to GitHub** with a GitHub CLI account; once signed in, **Change
  account** next to "Signed in as …" switches to another one (the account in use is
  preselected), or **Sign in another account** with a code entered on GitHub. The card
  says what each scope of the account's token is for, with **Grant access** when the
  tracker's board needs the `project` scope, and names the GitHub CLI's active account
  when it is another one. Task branches show the issues their pull request closes, and
  **Open PR** fills in `Closes #N` for them. Each branch says where its work is and
  whether deleting it loses anything: "merged in #7", "its commit is on main" or "its
  changes are on main" (merged another way, e.g. squashed) read **safe to delete**;
  otherwise it says what isn't on the repository's branch yet ("its issues are closed ·
  not on main: 1 commit, 9 files (+213 −100)"). **Review changes** shows its commits, the
  proof a pull request would carry, its files and its diff, with **Delete branch…** and
  **Open pull request…**. The card offers only **Delete branch** once nothing would be
  lost, **Review changes** and **Delete branch** once its pull request or its issues are
  closed, and **Open PR** only while there is work to merge (see
  [task branches](#when-a-task-branch-is-done-with)).
- **Work IQ**: the [Work IQ](docs/work-iq.md) account this agent uses for Microsoft 365 work
  context and how it connects ("ada@contoso.com through the Work IQ CLI"), and today's calls
  against its [budgets](#work-iq-audit-file-and-budgets) ("Today: 3 of 200 Work IQ calls (at
  most 25 per run)"). It also says where [sign-off notices](#sign-off-notices-in-teams-or-mail)
  go ("Sign-off notices: by mail to ada@contoso.com"), or, while they are off, the command
  that turns them on; a digital worker that uses its owner's account shows its owner's
  setting. **Sign in…** signs in through the Work IQ CLI, as
  `auth login workiq --cli` does: an account the CLI has signed in (empty: its default
  account) and, when the CLI isn't found, where it is; if the sign-in fails, the dialog says
  why and keeps what you typed. Your organization's own app (the hosted connection) signs in
  from a terminal instead: the dialog shows the command to copy. **Check** runs the
  [doctor](#checking-the-work-iq-connection) and lists each check (passed, failed or
  skipped) with its detail and, for the one that failed, the fix and who makes it (you, an
  admin or support); its last check is one real call, counted against the budget.
  **Budget…** sets the calls a day and per run, and **Sign out** asks first (the budgets and
  the audit file stay). A digital worker that uses its owner's account shows "Uses alice's
  account: …" with only **Check**; one its owner hasn't allowed to says how the owner turns
  that on. (API: `GET` and `DELETE /api/workiq`, `POST /api/workiq/sign-in` with
  `{"account", "cli_path"}`, `POST /api/workiq/doctor`, and `PUT /api/workiq/budget` with
  `{"per_day", "per_run"}`.)
- **Tracker**: link the repository (and project board) your plan runs are tracked on, see
  the board's statuses or why it isn't updated (a missing scope with **Grant access**, and
  the commands to run in a terminal instead; anything else with the command that fixes
  it, to copy),
  **Board items** (what is open, by status, with **Plan it** and **Draft with a model…**) and
  **Add existing issues**
  (the repository's issues and pull requests onto the board). A tracked plan's card
  links its issue, and each step its sub-issue (see
  [tracked work](#tracked-work)). It takes an Azure DevOps project too, as
  `ado:organization/project` (#1891): its runs get work items in the project's Azure Boards, of
  the type you give (empty: the process's backlog type), with a Task per step, made with the
  account of a repository you connected in that project, which needs Work Items (Read & write)
  there ([Azure Boards](docs/azure-devops.md#azure-boards)). The card shows the type and that
  account, or why it can't reach them; a run tracked there links its work item, and each step
  its Task, wherever a run on GitHub links its issues.
- **Task cards** show up to four lines of the task; **Show all** / **Show less** expands a
  longer one. A result scrolls in its card; **Open** shows all of it in a large view, to
  copy or download as Markdown. A running step's line under its progress counts its model's
  tool calls, edits and checks, and quotes, on its own line, what the model last said (its
  first line, cut at a word). A pull request step that waits for GitHub, the merge, a person
  or a sign-off names the wait, shows when it began, and folds its **Last maintenance
  round**; plan cards count it as waiting, as they do for an availability step while its
  peer finishes its work. Plan step badges and chips are teal for waits like GitHub checks
  or a free slot, amber for a person or sign-off, and gray for steps that haven't started.
- **Chat**: **All Peers** is public to you and your currently connected, allowlisted peers,
  not to the internet. This conversation is the activity feed, which also shows joins,
  leaves, refused connections (with **Allowlist…** for a teammate who allowlisted you first),
  and tasks peers delegate to you. Notices are rows with their time; a long one shows its
  start, with **Show more**. GitHub issues and pull requests a notice names link to GitHub
  in short (*acme/app#712*), evidence runs open in the page, and commits show their first
  10 characters. **All**, **Messages** and **Activity** above the feed choose what it shows
  (remembered in the browser). **New private chat** sends only to the peers you tick.
  Choose one peer (your boss, a worker, or another teammate) or several for a group.
  **Select All** ticks the peers currently connected that support
  private chat; it does not switch to All Peers or add peers that connect later. The composer
  shows exactly who can see the message before you send it. To reply, pick the private
  conversation; a reply goes to the same members, not everyone online now.

  **Conversations**, beside the feed, lists every **Ask an agent** conversation and private
  chat, pinned ones first, then the latest active, kept in your profile as lead sessions are:
  open one to read all of it and go on, after a reload or a restart too. **New conversation**
  starts another. From the list you can rename, pin, search, archive and delete them (see
  [Chat conversations](#chat-conversations)).

  Messages, yours and peers', public and private, show as Markdown (bold, *italics*, code,
  [links](https://...), lists, tables, code blocks; the line breaks you typed stay; HTML in
  a message stays text). In
  a message, **@name** of a peer this page knows (an allowlisted name, a connected peer's
  name or your agent's) shows as a chip with the name, tinted in that peer's avatar color;
  other @names stay text. **#N** links to issue N of the linked tracker's repository on
  GitHub when a tracker is linked. Mentions only change how a message looks: it still goes
  to the same people, whoever it mentions. The composer's **Preview** shows chips and
  links as the feed will.

  As you type, **@** suggests the peers (online first, digital workers marked) and your
  agent, and **#** suggests the squads and the issues of the plans in Tasks, from the same
  list as the plan editor's: Up and Down choose, Enter, Tab or a click types the choice in
  (Enter doesn't send while the list is open), Esc closes it.

  Use the web UI (`--ui`) on each participant's agent. Private messages go directly to each
  recipient, not through the boss. To reply to a group, all its other members must be
  connected to you, on your allowlist, and able to use private chat. A missing or older
  recipient blocks the send rather than changing the audience. A queued send is not a
  delivery receipt. Private messages are text only (up to 8,000 UTF-8 bytes and 64 recipients);
  only the local UI owner can read them. Each private chat is kept as a
  [conversation](#chat-conversations) in that agent's profile, so it comes back after a
  restart. They never enter the activity feed, a model, or Proofkin's task history or logs.
  Removing a peer in the web UI or with `proofkin peers remove` stops sending and receiving
  chat with that peer without restarting, but does not erase copies it already received.
  The removed peer also stops being offered to answer questions and stops being asked for
  context at once.

  Choose **Ask an agent** to ask a question without sending a chat message to peers.
  To ask a model, pick a **Responder** (this agent or a peer that lets you run tasks in its `data`
  folder). **Model** and **Reasoning** start at that responder's defaults and list the
  other choices it allows and its model supports. If a model or reasoning level you selected
  is withdrawn after you ask, the question fails rather than substituting another choice.
  Update peers before choosing them as chat responders. Only the typed question goes
  to the chosen model provider, in an empty workspace without peer memory or built-in tools.
  A Copilot question's model gets its own short instructions instead of the CLI's: it is
  told it has no tools unless it can use Work IQ, and is told nothing about the responder's machine.
  Its reply shows in the conversation and is kept there and under **Tasks**, never in the
  activity feed. For a failed question, the
  responder's audit log records a fixed reason, not the provider's error text.
  Codex questions use the profile's sign-in but load nothing from its Codex `config.toml`.
  A model provider configured there, such as Azure OpenAI, does not apply to questions.

  A digital worker you've enabled for Work IQ is marked **uses Microsoft 365 (Work IQ)** for
  Copilot and Claude when its gateway is on. For your questions it can use the read-only Work IQ
  tools, without a folder's `workiq` server. Calls are audited as `chat-ask`; no changes are
  offered and no sign-offs are requested, and its answer offers no next steps (those come
  only under answers from this agent, Microsoft 365 Copilot or a Work IQ agent). Other peers
  and Codex questions get no Work IQ tools.

  To ask Microsoft 365, sign in to [Work IQ](#microsoft-365-work-context-work-iq), then pick
  **Microsoft 365 Copilot (Work IQ)** or one of your organization's named agents in
  **Responder**. Your question appears in the conversation at once and the box clears.
  Under it, **Asking Microsoft 365 Copilot…** shows how long it has waited, then each step
  Work IQ reports (such as "Searching your mail") and any partial answer as it arrives.
  The ask is a running task in **Tasks** from the moment you send it, and a page reload
  brings the running turn back. **Stop** on the pending turn cancels it: the turn says it
  was stopped and the conversation keeps its earlier turns. An answer may take up to three
  minutes and the question is never sent twice; past that the turn says Microsoft 365 took
  too long and offers **Try again**. The answer and its citations then replace the status
  and are kept in the conversation and in **Tasks**. A follow-up in the same conversation
  gives Work IQ that responder's latest turns there as context: at most 6, within 16,000
  characters, after a reload or a restart too, while you can read all of it.
  **New conversation** asks without earlier turns, and the conversation you leave stays in
  the list. Choosing another responder goes on in the same conversation: a Work IQ responder
  gets only the turns it answered there, and a model responder only your question.
  Microsoft 365 questions use your own sign-in and go only to Work IQ for their answer, not
  to a peer, the shared-notes lookup or the activity feed. If you ask from a digital
  worker that you allowed to use Work IQ, it uses your account, not the worker's.

  Under an answer from this agent's model, Microsoft 365 Copilot or a Work IQ agent,
  **Next steps in Microsoft 365** may offer up to 6 cards: a reply in Teams or by mail, an
  answer to a meeting invitation, an event or a reminder the answer points to. This agent's
  model proposes them from your question and the answer; each is a draft you can edit, and
  nothing changes until you press its button (**Send**, **Accept**, …), which makes exactly
  the change the card shows, once. See
  [Next steps from an answer](#next-steps-from-an-answer).

  The answer can also propose steps through your other tools
  ([#1746](https://github.com/mcbelton/proofkin/issues/1746)), and the heading then says
  **Next steps**. Each is a card of its own, within the same 6, and, as those in Microsoft
  365, they are proposed only while Work IQ is signed in:
  - **Comment** on a pull request, or **Post the review** of it, on GitHub with the account
    gh is signed in with, or on Azure DevOps with the account its repository is connected
    with. The card shows the repository, the number, the host and the whole text.
  - **Start the plan**: this agent's model drafts a plan for the item, as the Develop lead
    does, and the card shows its text (*Drafting the plan* meanwhile). It starts only when
    you sign off that text, once.
  - **Run** a task on one of your digital workers: the card shows the worker, its folder and
    the task. Its result comes back to the card, and the Microsoft 365 changes it points to
    become cards of their own, each signed off on its own.
  - **Call** a tool that changes things, of an MCP server one of your folders offers: the
    card shows the folder, the server, the tool and its arguments (edited as a JSON object).

  How these cards work:
  - **Only what your tools can make.** As it proposes, the model is told the tools you have
    now: Work IQ's change tools when Microsoft 365 changes are on; each tool of your folders'
    MCP servers, with what its `readOnlyHint` and `destructiveHint` say (a hint the server
    doesn't give takes the MCP specification's default: it changes things and may destroy
    them); the GitHub account gh is signed in with and the Azure DevOps accounts your
    repositories are connected with, by name, never a token; and Proofkin's own actions
    (drafting and starting a plan, a task on a digital worker). The agent checks each
    proposal against that list, not only the prompt: a step of any other kind gets no card.
    One a tool of yours can't make now still shows, and its card says what's missing and how
    to fix it (gh isn't signed in, no Azure DevOps account is connected to the repository,
    no such worker or it isn't running, no folder offers that server or tool now), its
    button off, with **Copy draft**.
  - **Never from quoted words.** As with Microsoft 365's cards, a step comes from your
    question or the answer's own words, never from what the answer quotes (a mail, a
    message, a tool's result). A pull request, or the issue a plan is for, is one those
    words name by its number.
  - **Signed off exactly as it will be made.** **Edit** changes the words, the plan or the
    arguments; the button signs off what the card shows by its SHA-256, as Microsoft 365's
    cards do, so an edit needs a new sign-off.
  - **Made once, its outcome shown.** Not a second click, a reload or a restart makes it
    again. The card then says how it ended: *Done* (with the comment's link), *Failed* with
    why, or *Outcome unknown*, also when the agent stopped while making it.
  - **Audited without its text.** Each one made is a line in `audit.jsonl` with its kind,
    what made it, what it acted on by name and how it ended, never its words, arguments or
    result: `Chat action 0123456789abcdef (pull_request_comment) in conversation
    fedcba9876543210: github acme/app#12, done`.
  - **Nothing approves or merges a pull request.** A review comments or requests changes,
    never a vote: on Azure DevOps, and on GitHub on your own pull request, where changes
    can't be requested, it is a comment that starts with **Changes requested.**, as its card
    shows. A step that would approve or merge gets no card, whatever the model proposes: a
    review that approves, a comment with a line that tells a bot to (`/approve`, `/lgtm`,
    `/merge`, `bors r+`, `@dependabot merge`, `@mergifyio queue`), or an MCP tool whose name
    or arguments would (`merge_pull_request`, `"event": "APPROVE"`, `"autoComplete": true`),
    even one its server says destroys nothing. The button checks again before it makes
    anything.
  - **A destructive tool is never offered.** An MCP tool that may destroy things isn't in
    the model's list and gets no card, whatever the model proposes. Before a call the
    server is asked again, and a tool it now marks destructive isn't called.
  - **A read-only tool runs only on your click.** Its card's **Read** runs it once, with
    the arguments shown. What it answers comes back to the card as external content, with
    its source: data, from which no step is made.

  For model responders, **Look up context in peers' shared notes** is on by default.
  After you pause typing for 400 ms, the composer previews the words it hashes and the
  peers it would ask. The responder, model and reasoning choices stay in place as you type.
  The last preview for the responder stays visible, marked **Updating…**, and the button
  says **Checking…** while the new preview loads. With lookup on, you can send only after
  the preview matches your question. A change to which connected peers can receive the lookup
  refreshes the preview; a change in peer load doesn't.
  Eligible sources get unsalted SHA-256 hashes of up to 16 topic words, not the full
  question or any chat history. A peer can guess common words by hashing a word list.
  Untick the box to ask without the lookup; no peer gets a context query.

  To make notes searchable, put UTF-8 `.txt` or `.md` files directly in a `chat-context`
  folder at the root of a share (including `data`). Publish only notes suitable for that
  share's audience. Proofkin skips linked files, Work IQ marked files, and files with
  recognized secrets.

  The source requires a folder grant for you and for any peer you chose to answer.
  Being the boss or owning a worker gives no automatic grant. The source checks the
  live and saved grants and shares again before sending. At most four matching lines are
  shown, each labeled with its peer, share, relative filename and line. If none can be
  released, including when a source is offline or access was revoked, you see
  **Context is unavailable**. The
  excerpts are only in the current Ask response: never in chat or task history,
  notifications, caches, logs, or model input. A revocation does not recall copies
  already released to an authorized requester. All Peers and private messages do not
  search shares.
- **Run task**: pick a provider and where to run it (*This agent*, a named peer, *Any peer*
  when several serve it, or a squad: its least busy member that can run it, moving to another
  member if that one turns it down; the built-in **#any** is every peer on your allowlist), and the peer's folder. **Model** and **Reasoning** list
  what that peer lets you pick (its defaults selected; see [Models](#models)). If that folder offers MCP servers, tick
  the ones the task may use (each shows what its owner says it is for). Where you have
  full access to the folder, tick the checks its runtime runs after the model
  (**Verify with**, and how many attempts it gets while they fail): the task is proven
  only if they pass, and it is kept under **Evidence runs**. The **+** beside the text box,
  a paste or a drop sends [images, documents, knowledge topics and links](#attachments-in-a-message)
  with the task, to the peer that runs it only.
  The **Tasks** panel shows status and elapsed time, what the peer is doing right now
  ([live status](#live-status)), renders results as Markdown, can copy
  results and errors, has a **Cancel** button on running tasks, and links each plan step,
  and each task kept as evidence, to its **Evidence run**. A plan is one card with a bar of
  its steps, its steps in the order they run, **View graph** (its steps as a
  [graph](#the-plan-graph), live), **Cancel plan** and **Evidence run**, and
  **Resume…** once its run stopped (see [Resume…](#web-ui-resume) below); a
  [team step](#team-steps-handing-work-down-a-level) shows its lead's team steps under it,
  live. **Plans**, in the panel's head, shows every plan as one graph, with how they wait for
  each other ([the Plans view](#the-plans-view)). The latest 200 tasks are kept
  in the profile (`tasks.json`, long results cut at 32,000 characters) and come back
  after a restart; one the agent stopped in the middle comes back cancelled, saying so,
  but a plan's steps come back running: the plan goes on (see
  [squads and plans](#squads-and-plans)). The feed says how many it cancelled and where
  each goes on: a chat question with **Ask again**, a plan step with its plan's
  **Resume…**.
  A question asked in **Chat** that failed or was cancelled (by you, or by the agent
  stopping) has **Ask again** on its card in **Tasks**: it asks the same responder the same
  question, with the same provider, model and reasoning effort (`POST /api/chat/ask` with
  `"repeats": <its task ID>`), without looking up context in peers' notes. The new task's
  card links back to the question it asks again, and the old card says **Asked again (#N)**
  and offers it no more. A question sent with images says to ask it again from **Chat**,
  since its images aren't sent again from Tasks. Plan steps, running tasks and answered
  questions have no **Ask again**: a plan's steps go on with **Resume…**.
  **Clear finished** lets the done and cancelled ones go, with their skipped steps (running
  ones stay). Failed ones stay until you clear them: a task that failed, and a plan whose
  newest run failed (see below), so you can look at them first, or while the boss waits to
  resume them. The button stays in the **Tasks** head; while nothing that didn't fail can
  go it is disabled and says why ("Nothing finished to clear: plans that run, wait or are
  being resumed stay", as its tooltip and to screen readers), and its confirmation says the
  failed ones stay. While failed plans or tasks can be cleared, the head says how many ("2
  failed, kept until you clear them") and offers **Select failed**, which ticks them and
  shows the bar below. A plan that failed while a run resuming it goes on has no box: once
  you select something, the bar says "Plan N is resumed in plan M: clear it with that run".
  To clear only some, failed ones
  included, tick
  the box on each finished plan or task card (done, failed or cancelled; running and waiting
  ones have none): a bar then offers **Select failed**, **Select all finished** and **Clear
  selected (N)**, which asks once, saying how many plans and tasks go. A plan goes with its
  steps, and evidence runs stay either way. The boxes are labeled for screen readers, the
  bar's buttons are reached with Tab, and once nothing is selected focus goes back to the
  **Tasks** heading. The page clears them with `DELETE /api/tasks` and a body such as
  `{"plans": [7], "tasks": [3, 5]}`: only those go, failed or not, and it refuses the whole
  list, clearing nothing, if one of them hasn't finished (409), isn't in the list (404) or is
  a plan's step (400: clear its plan). Without a body it clears every finished one but the
  failed ones, as **Clear finished** does.
  A plan and the runs that resume it go together: they show as one card (see
  [Resume…](#web-ui-resume)) with one box, on the outer card, offered once the newest run
  has finished, and both **Clear finished** and **Clear selected** clear the whole family
  (the agent keeps a plan while a run resuming it goes on). **Clear finished** keeps a family
  whose newest run failed and clears one whose newest run is done or cancelled whole, its
  earlier failed runs with it. When the list grows past 500 tasks (200 kept across restarts),
  the oldest done and cancelled plans and tasks go first; failed ones go, oldest first, only
  when that isn't enough.
  Each plan's card is titled with its plan ID (*Plan 7 · started 10:42*), the number its
  evidence run keeps (`plan` in `run.json`, shown by `proofkin runs list` and `runs show`).
  A plan ID is never given to another plan or task, even after **Clear finished** and a
  restart. Starting a resume names both plans: *Resuming run 1716… (plan 7) in plan 9*.
- **Plan** mode: write a [plan](#squads-and-plans) in the composer (Enter adds a line,
  Ctrl+Enter runs it), or press **Open editor** for a full-size editor with four views of
  the same plan:
  - **Builder** (forms, no syntax to learn): what must be true (claims), then a card per
    step, an agent task, a team task (handed to a peer's [team](#team-steps-handing-work-down-a-level);
    only folders that take team steps are offered) or a sign-off: who does it (connected peers, their folders and
    squads, `#any` too in each folder a peer shares with you, or [Microsoft 365 Copilot](#asking-microsoft-365-in-a-step-workiq)), what to do, the [agent](#agents) it acts as (with what that agent brings),
    skills (picked from a list with what each is for), the checks
    the folder offers (and the built-in ones), the claims it proves, the steps it waits
    for, and more options (tries, model, knowledge,
    [Microsoft 365 search](#microsoft-365-search-in-a-step-workiq), MCP servers, when to cancel it, its
    issue when runs are [tracked](#tracked-work), and how
    far down a team task may go). It can't hold the
    usual mistakes: a task proves claims only once it has a check, a step can't wait for
    one that waits for it, renaming or removing a step or claim updates what refers to
    it, and what a card still needs is said on its field. **Run plan** goes to the first
    field still missing.
  - **Text**: the plan as text, with everything it can use beside it. A click adds to
    the step your cursor is on, in the place the plan syntax expects (skills you click
    add up, who runs it is replaced), or starts a new step on an empty line, then
    selects what to type next.
  - **Describe**: say what the plan should do (or name an issue, or a work item in Azure
    Boards), and your profile's model writes it into the other two views, checked; with a
    plan in the editor, say what should change. **Draft with a model…**, beside **Start
    from a playbook…**, opens the editor here. See
    [Drafting a plan with a model](#drafting-a-plan-with-a-model).
  - **Graph**: the plan's steps drawn from its text and drawn again as it changes, with the
    plan check's problems marked on their steps (red for an error, amber for a warning).
    See [The plan graph](#the-plan-graph).

  The plan is checked as you go, and problems with a clear fix come with a button that
  makes it (in the builder, on the card they are about).
  As you type a plan, in Plan mode and in the editor's Text view, each part has its color:
  settings such as `track:` and `kind:`, step names and the steps `after` names, claim ids,
  `approve`, `pr` and the other step kinds, who runs it (`@peer:folder`, `#squad`), option
  keys (`verify=`), issues (`#12`) and `// comments`. The colors are the theme's, readable in
  the light and dark themes, and never say anything alone: an option key a step doesn't take
  (where the step's text starts), a step name or claim id the plan can't use, and each
  problem the check reports are underlined on their line (wavy for an error, dotted for a
  warning), and what is wrong is said under the plan where the cursor is, and in a tooltip
  when you point at it. The text box is still the browser's own, so undo, typing in any
  language, spell check and screen readers work as always; without JavaScript, or if the
  colors fail, it is the plain text box.
  As you type who runs a step, the same boxes suggest: after `@`, the peers (online ones
  first) and the folders they share with you (`@belton-devbox:proofkin`), `@workiq` and
  `@me`; after `#`, the squads (`#any`, `#dev`, `#any:proofkin`). Each says whether it is
  online (a squad, how many of its members are), and only those the step can use are
  offered: `@me` for a sign-off (`approve @me`), a folder for a pull request step, a peer
  for `online`, `pause` and `offline`. After `#` in `issue=` or `track:`, they suggest the
  issues of the plans in Tasks with their titles (`#N` in the repository the plan tracks
  in, `owner/repo#N` in another; typing words of a title finds it too). After an option's
  `=`, its values for the step's `@peer:folder` or `#squad:folder`: `verify=` the folder's
  checks, `mcp=` its MCP servers, `skill=` your skills, `model=` the models its peers let
  the step pick and `effort=` the levels that model supports. After `after` (and each
  comma) and `apply=`, the plan's step names, each with who runs it and what it does;
  `apply=` offers only the steps it runs after that have work to start from. Typing more
  narrows the list. **Up** and **Down** choose, **Enter** or **Tab** inserts (with the
  list open they don't run the plan, start a line or leave the box), **Esc** closes it,
  and a click picks one. A value in a list (`after`, `verify=`, `skills=`) is inserted
  without a space, so you can type a comma and the next. **Ctrl+Z** takes an inserted
  choice back. Screen readers announce the list and each choice, and keys typed while an
  input method composes stay with it.
  The same list helps as an editor's IntelliSense does, each choice with what it means in
  one line: typing a word after who runs a step suggests the options that step takes
  (`verify=`, `skill=`, `model=`, `attempts=`, …; a `pr` step only `reviewers=`, `draft=`,
  `merge=` and the others a pull request takes), and choosing one inserts `verify=` and
  shows its values; at the start of a line, a new step and the settings the plan may still
  have (`kind:`, `about:`, `track:`, `model:`, `claim:`, `retro:`, …); after a step's name
  (or its `after` list), the step kinds (`approve`, `team`, `pr`, …). **Ctrl+Space** opens
  the suggestions where the cursor is, even with nothing typed yet, and says so when there
  are none. Pointing at a colored part of a plan shows what it means in a tooltip (with
  what is wrong there), and with the cursor on it, it is said under the plan: what a
  setting or an option does, what a step kind is, who runs a step (or signs it off) and in
  which folder, the steps it waits for, the claim it proves. The meanings live with the
  plan check's own words, and a test keeps them equal to the words the plan parser takes.
  Beside **Run plan** in Plan mode and the editor, **Model** and **Reasoning** choose
  defaults for the whole plan. The choices write `model:` and `effort:` into the plan
  before its claims and steps; choosing a peer default removes the corresponding line.
  The menu offers the models the steps' peers allow in common, counting online squad
  members. If the steps use different providers, choose each step's model in the editor;
  you can still pick reasoning for the plan. A step's own `model=` or `effort=` always wins.
  Steps show which steps they wait for, and skipped steps are flagged. **Schedule…** runs
  the plan on its own at set times ([scheduled plans](#scheduled-plans)). When you're
  signed in to GitHub, **Track on GitHub** lets you pick a **New issue** (with a sub-issue
  per step), an **Existing issue…** (`#N` in **Repository**, or `owner/repo#N`), or
  **Don't track**. For a run tracked in Azure Boards it is **Track in Azure Boards**, with
  **New work item** and **Existing work item…** (`#N` in the project, or
  `ado:organization/project#N`, as a draft for a work item writes it), and needs no GitHub
  sign-in ([A work item you name](docs/azure-devops.md#a-work-item-you-name)).
  **Repository** shows the plan's tracking destination. Type another
  `owner/repo` to set `tracker:`; clear it or enter the linked default to remove that
  line. With no link or repository named, the note says the run won't be tracked.
  Otherwise it names the repository, who can read its issues, the board and the assignee.
  The editor looks up an existing issue as you type, with a warning if it is closed
  (running reopens it) or missing (the plan would run untracked). Run plan and Schedule…
  ask for a missing issue number. **Kind**, beside it, says what kind
  of work the plan is (*None*, Bug, Feature, Enhancement, Docs or Task): it writes the
  plan's `kind:` line, and *None* removes it. When the run is tracked, the line under it
  says what that does: *The run's issue is labelled `bug` (and typed Bug where the
  repository has issue types).* For an existing issue it says that the issues the run
  makes for its steps get the label, and that the issue keeps its own. The Builder and the
  Text view keep the `kind:` and `about:` lines as written; edit the description in the
  Text view. "What is a
  plan?" stays folded until you open it. Open, it is up to 280 px tall (scroll inside it
  for the rest), even in a short window: there the composer scrolls to reach the plan and
  **Run plan**, rather than squeezing the explanation.
- **Knowledge**: the knowledge base's topics and TSGs. **Import from Microsoft 365** does
  what `proofkin kb import workiq` does: you name the topic, say what to look for and where
  (all of your Microsoft 365, or your mail, meetings, files, Teams messages, people or
  connectors) and whether to replace a topic of that name, and, under them, how many
  characters to keep (1,000 to 64,000; 16,000 by default) and how many results (empty: all
  that fit). The dialog checks those on the field, saying what's wrong next to the buttons,
  and says how many results were kept, with their labels, and how many were withheld, or
  why nothing was imported; when it cut the text, where and about how much wasn't kept, and
  when you asked for fewer results, how many were left out. A cut topic shows a **cut**
  badge next to its size in the list (and its button says so to a screen reader). The
  dialog follows [the UX guidelines](docs/ux-guidelines.md): labels above the fields, hints
  below, keyboard and focus as in the other dialogs, and the badge's colors meet WCAG AA in
  both themes. The topic keeps where it came from, so it goes only to peers whose Microsoft
  365 grant covers its labels: its line in the list shows them (*Microsoft 365 · General*),
  and says so when hovered. The page says *no label information* where the label is
  `unknown`: such a topic is **Private** until you give it a sharing scope, and no peer's
  grant includes `unknown`. Open a topic and choose **Delete topic** to do
  what `proofkin kb remove <topic>` does (`DELETE /api/kb/{topic}`, with the page's access
  token). The confirmation names the topic and its size, and the
  [stand-in](#stand-in) topics that answer from it: one with no other knowledge and no MCP
  tools then only takes messages until you change it, and the toast says so again. The
  list redraws without the topic. `plan-lessons` shows each lesson's counts, with
    **Useful**, **Not useful**, **Pin** and **Delete lesson**, and **Add lesson** for your own
    (see [Plans learn from their runs](#plans-learn-from-their-runs)); it also has
    **Delete topic**, which deletes them all. `owner-decisions`, your decisions, shows each
    with when and where you said it, with **Edit decision**, which puts its words in a field
    in their place (**Save decision** dates it now, said on the Knowledge page), and
    **Delete decision**, which asks first (`PUT /api/kb/owner-decisions/{id}` with
    `{"text": ...}` and `DELETE /api/kb/owner-decisions/{id}`, with the page's access token,
    each audited). It has no **Delete topic**: your decisions change one at a time, and a
    lead adds or changes one only as you approve it
    ([Your decisions](docs/owner-decisions.md)).
  Each topic's line, and each skill of your own under **Skills** (and in **Plugins &
  tools**), shows its sharing scope, who plan steps may give it to (#1551): **Private**,
  **Own peers**, **Named peers** or **Any peer**. The section says once that topics and
  skills from before scopes keep **Any peer** (a new topic starts as **Own peers**) and that
  Microsoft 365 labels still apply on top. Open a topic or skill to change its scope under
  **Sharing** (`PUT /api/scopes/topics/{topic}` or `/api/scopes/skills/{name}`, only with
  the page's access token): **Named peers** picks from the peers on your allowlist and your
  squads, and **Personal** marks a topic personal, which makes it private until you give it
  another scope. On an agent that runs other people's tasks, the knowledge their agents sent
  waits under **Shared with this agent**, each topic and skill by its name, size and hash:
  **Keep selected** keeps the topics you check, under the names you give (asking first
  before it replaces one of yours), and the lesson this agent's memory held back from the
  task if you check it; **Keep nothing** drops it all. Until then this agent keeps none of it.
  [Sharing your knowledge with peers](docs/knowledge-sharing.md) has the details.
- **Schedules**: each schedule in plain words, its next run, its last run's result (with
  a link to the evidence run), and Run now, Pause/Resume, Edit and Delete.
- **Plugins & tools**: import [plugins](#plugins-skills-agents-and-mcp-servers-packaged-together)
  (review what one contains first; importing runs nothing), offer, pause, change or remove
  [MCP servers](#mcp-servers-owner-controlled-tools-for-peers-tasks) in your shared
  folders (by hand, from an MCP configuration file or from a plugin), and add or remove
  your own skills and agents.
- **Agent factory**: your [factory agents](#the-agent-factory) and drafts: start one from a
  template or your words, edit and check its blueprint, evaluate it (the estimate first, then
  live progress) and read its evaluations (the gate, each model's results, the failing runs);
  release, deploy, roll back and retire it, watch it for drift, improve it and publish it.
  Each agent is one button that opens it, with a line saying what needs your attention;
  retired ones are under **Retired (N)**. **From peers** opens **Agents from peers**: what
  peers publish to you, to import, and what you share, and with whom.
- **Connect other agents**: let agents on this computer (VS Code, Claude Code, any MCP or
  A2A client) hand work to your peers: turn it on or off, copy the addresses and ready-made
  client setups, show or replace the token ([Connect other agents](#connect-other-agents-mcp-and-a2a)).
  Their tasks show up under **Tasks**, marked *asked by another agent*.
- **Squads**: create, view (members, who is online, running tasks, what each runs), change
  (**Change…**: who is in it) and remove squads. The squad dialog says what each peer would
  take as a member (its providers with their default model and reasoning, and the folders
  it shares with you, marked when they have a team plan), or why no step can go to it: an
  agent that only delegates (no providers, no team plan) takes none, and the card marks it
  **takes no steps**. A squad whose members all take none isn't saved.
  The built-in **#any** comes first: every peer on your allowlist, with who is online. It
  has no **Change…** or **Remove**, and **New squad** refuses the name `any`. A squad named
  `any` saved before `#any` was built in says that it hides it, and offers only **Remove**.
  Under each member, once an evidence run says, a short line says how long its checks
  typically take by folder, and which last timed out (see
  [Squads and plans](#squads-and-plans)).
  Digital workers show their owner and role in the peer list.
- **Waiting for your approval**: approval requests from plans (yours or teammates'), with
  what you're approving and Approve / Reject (a rejection needs a reason), and **Ask for
  changes** where the sign-off allows another round (it needs a note saying what to change).
  A plan step that would take a topic or skill of yours to a peer outside its sharing scope
  waits here too (#1551), named by its name, scope, size and hash, the peer, the step and why,
  never its text: **Share once**, or choose under *Its scope after sharing* to widen its scope
  for good to the peer or a squad of yours it is in (**Share and widen scope**); or **Refuse
  and run without it**, or **Refuse and stop step**, which asks first
  ([more](docs/knowledge-sharing.md#4-approval-beyond-the-scope)).
- **Evidence runs**: every plan run, and every task kept as evidence, with what it was
  about and its verdict. Open one to read its report (claims, checks, commits, signatures)
  and a fresh signature check, or **Download** its `run.json` for anyone to verify
  (`proofkin runs verify --file`). Its work can go in a pull request from there
  ([after the run](#pull-request-steps-opening-the-pull-request-from-the-plan)), or a new
  plan can start from it before it is merged (**Build on it…**, `base=RUN:STEP`), even once
  your repository moved on: its work is merged onto the repository as it is now, conflicts
  left for the step's model. Results
  that carry valid signed evidence show **Signed ✓**. A step that searched Microsoft 365
  (`workiq=`) or asked it (`@workiq`) shows where its work context came from: how many
  results were kept, with their labels (*no label information* for those Work IQ gave
  none, such as an answer without citations), and withheld, and each source's title, kind,
  label and link, never what it said.
- <a id="web-ui-resume"></a>**Resume…**: a plan whose run stopped (a step failed, was
  cancelled or didn't run) has **Resume…** on its card in **Tasks** and in its evidence
  run ([resuming a run](#run-resume)). Its dialog lists the steps it reuses and those that
  run, each with why, and for each failed step how it goes on: **Run it again** (the
  default), where it ran or on another peer or folder the plan check accepts (`#any:folder`
  among them; for a step with `apply=`, the peers other than the one that made the applied
  work first), or **Send its
  work back with its result**, offered only when the step builds on a model step's work.
  Then the steps that made that work are done again first, and the steps after them run
  too; the lists follow your choice. While work is sent back, an optional note goes with
  it. A step its timeout cancelled says how long it ran and had waited (*Its timeout=1h
  cancelled it: it ran 1 h and had waited 44 min.*), and under **Run it again** offers an
  optional **New timeout**, written as in the plan (such as `90m`, `2h` or `1d`; at most
  7d), beside the one it ran with (*instead of 1h*); left empty, the step keeps that one.
  **Resume run** starts the new run, whose steps show in **Tasks**. If resuming is
  refused (the run is being resumed already, say, a record it would reuse doesn't check
  out, or a new timeout is over 7 days), the dialog says why in the agent's words,
  naming the step. A run and the runs that
  resume it are one card in **Tasks**: each resuming run shows inside the card of the run it
  resumes (a second resume inside the first), titled with how it started, such as
  *Resumed automatically · try 1 of 2 · plan 71 · resumes plan 70* or *Resumed manually ·
  plan 72 · resumes plan 71*. The outer
  card's bar and line show the newest run's state (*3 of 4 steps done · ship running in plan
  71*), and a failed or cancelled step of an earlier run shows **resumed**, linking to the
  plan that took it up. Only the newest run offers **Resume…**, once it has stopped: an
  earlier run has no Resume…, and its title line links instead to the run that resumed it
  (*Resumed in plan 71*, while that run goes on and after it ends). A stopped run the boss will resume by
  itself says so: *Resumes automatically at 12:10 (try 1 of 2): belton-devbox stopped before
  it finished the task*, with **Resume now**, which starts that resume at once as a manual
  resume, taking it over. Its button says **Resuming…** while the request runs, a second
  click sends nothing, and a refusal shows under it in the agent's words; once the resume
  starts, focus moves to the new run's card. With automatic resumes turned off under
  **Plans**, a stopped run's card says so instead (a plan's own `resume: off` isn't shown
  there). The nested runs are a labelled list inside their card, so Tab and screen readers
  follow the nesting; a disabled **Resume…** names its reason as its description; the
  *resumed* status uses the info colors, which meet WCAG AA in both themes. The page reads
  all this from `GET /api/state` and `GET /api/runs` (`auto_resumes`, `run_links`); it
  infers none of it. The evidence run of a run links the run it resumes and the run that
  resumes it, and the **Evidence runs** list says so too. On a failed or cancelled step of a stopped
  run, **Try again** resumes it with the default choices. The button says **Resuming…**
  while the request runs. If the run is still going or has no saved record, the card says
  why you can't retry. Once resumed, the step says **Resumed in plan N** (or **run**, when
  its plan isn't listed) and links to it, adding how the same step ended there when known (for example, *pull request #646
  merged*). A team run you led for a peer's team step is that peer's to resume, with the
  plan the step is in.
- **Audit log**: peer tasks on agents with `--serve`, the boss's delegated sign-offs, and
  each topic or skill of yours a plan step shared with a peer (by its name, size and hash,
  with who approved it beyond its scope, never its text), updated live.
- **Get started**: a new agent (nobody on its allowlist yet) shows its first steps in
  place of the empty conversation: share your ticket, add a teammate's, create a
  digital worker, start an app with **New repository**, or make an app of several
  repositories a [project](#projects-an-app-of-several-repositories) (done once there is
  one). When a shared folder's linked repository has no CI workflow, a step says so and
  offers **Add CI…** and, for a folder that takes pull request steps, **Merge on checks**
  (see [Repositories without CI](#repositories-without-ci)).
- Times show their day when it isn't today ("Yesterday, 9:25 PM", "Nov 18, 9:25 PM").
- A task's prompt and a team step's text show as Markdown (code spans, bold, italics,
  links to web addresses, in bold and italics too, autolinks such as `<https://…>` shown
  without their brackets, lists, paragraphs; markup in the text stays text). A long prompt
  is cut at about four lines
  with a fade until **Show all**.
- **Write / Preview**: the text boxes whose text shows as Markdown (the chat composer, a
  sign-off's note, **Add a skill** and the plan editor's **Describe** tab, both its goal
  and its **What should change?** note) have **Write | Preview** at their top left, as
  GitHub's comment boxes do: two options, the current one selected (one radio group, so
  screen readers announce which is checked; the arrow keys switch too). In Chat and Lead,
  **Send** goes under the box and its hint, on the right, as GitHub's **Comment** does.
  **Preview** shows
  the text in the box's place as it will look
  (a message in its bubble, a note as the audit log shows it, a skill without its front
  matter, a task's text as its card shows it). **Ctrl+Shift+P** switches while the box,
  its preview or the switch has the focus; switching back keeps the text, the cursor and
  where the box was scrolled. The preview is in the tab order, so it can be scrolled and
  read by keyboard and screen reader. A short hint under each of these boxes says what it
  takes: Markdown (`**bold**`, `*italic*`, `[link](https://…)`, `` `code` ``) and
  **Ctrl+Shift+P** to preview, and in the chat composer that `@` mentions a peer and `#`
  links an issue. In Plan mode, and in the plan editor's **Text** view, the hint under the
  plan says that it is colored as you type, that **Ctrl+Space** suggests what goes where
  the cursor is, with what it means, and that `@`, `#` and `key=` (like `verify=`)
  suggest what to type. The hints are muted text readable in the light and dark themes
  (WCAG AA), and screen readers read them with their box. The same
  boxes have the Markdown shortcuts (Cmd on a Mac): **Ctrl+B** and **Ctrl+I** wrap the
  selection in `**` and `*` (again to unwrap), **Ctrl+K** makes it a link with its address
  selected to type over, and pasting a web address over selected text makes the text a
  link to it. Undo takes each back. Knowledge topics have no text box in the web UI (write
  them with `proofkin kb add` or import them from Microsoft 365); **Knowledge** shows them
  with the same renderer.
- **Light, dark or System** theme (follows the OS live; the choice is remembered). Keyboard
  accessible, screen-reader labelled, WCAG AA contrast in both themes, works on phone-sized
  windows, honours reduced motion. From 1180 px wide down the page scrolls instead of
  squeezing the composer, while the conversation and its composer stay in view. On phones
  the feed scrolls in itself and the composer is shorter, so both fit the first screen.
  Anything that deletes or withdraws something asks first, in the page, saying what stays.
- **Your layout**: the peers pane (left) and the tasks pane (right) each have a head with
  their counts ("3 online", "1 running"), a **Maximize** button and a collapse button.
  Collapsed, a pane is a slim rail with its title and counts, and the conversation takes the
  room; the same button expands it. **Maximize** makes a pane fill the page (the conversation
  has one too, above the feed); press it again to show every pane. Maximized, the peers pane
  uses the page's width: its machines stand side by side, each a column with its agents, and
  their last hour's charts are as wide as their column. Drag the border between
  two panes to resize them, or focus it (Tab) and use the arrow keys (Shift for bigger
  steps, Home and End for the smallest and largest). Each card in a pane collapses to its
  heading with the chevron beside it. In a narrow pane a card's buttons, notes and count
  move onto a line under its heading, aligned to the right, instead of running over it; a
  button's label never breaks. Under the feed, **Composer** hides the composer (where
  you write for **Chat**, **Run task**, **Plan** and **Lead**) so the feed grows, and the
  border above it resizes the split between the feed and the composer the same way. The
  layout is kept in this browser; **Reset layout** in the header returns every pane, card
  and the composer to the default. On phones the panes
  are tabs (**Conversation**, **Tasks**, **Peers**; arrow keys move between them).
- **Compact peer cards**: under **Connected peers** a card shows the peer's name, how busy
  it is, its Proofkin version and whether it's older than this boss. **Details** opens the
  rest: its endpoint id, providers, machine, upgrade hints and its buttons (**Availability**,
  **Pause**, **Machine limits…**, **Upgrade**). It stays open as the list updates.
- **Settings**: the gear in the header (or the address `#settings`) opens the Settings page,
  which holds all of the agent's configuration. The main page keeps the peers, the feed, the
    composer and the tasks. Its sections are **This agent** (name and identity, your name,
  the ticket, pause, keep awake, limits, upgrades, automatic resume and delegation), **Peers
  and allowlist**
  (with squads), **Shared folders and checks** (each folder's task limit and pull requests,
  the pull request checks set with `proofkin share pull-requests`, and **Where CI's checks
  run**, the menu that was next to **Tasks**), **Models and
  providers**, **GitHub and the tracker** (with how pull requests merge, and
  [projects](#projects-an-app-of-several-repositories)), **Work IQ and
  notices**, **Stand-in**, **Digital workers and the factory**, **Remote access** (the hosts
  the UI answers at, GitHub sign-in), **Tools and MCP servers** (with Connect other agents)
  and **Data and retention**. Each section links to its own address, such as
  `#settings/github` or `#settings/workiq`, which you can bookmark or share with your other
  tabs. The cards this README names (the GitHub card, the Tracker card, the Work IQ card,
  the Stand-in card and the others) are now in these sections. They keep their controls and
  dialogs, which save through the same API as before. Each setting shows its name, its
  current value and a line on what it does. **Search settings** filters them by name or by
  word (*budget*, *retention*, *pull request checks*) and says how many match. Escape clears
  the search, and so does choosing a section. Where the main page needs a setting, it links
  to that setting: **Set up GitHub** in Lead when no folder has a repository yet, **Add a
  peer** and **Peers and allowlist settings** under Connected peers, **Plugins & tools**
  under Skills, and **plan settings** under Schedules. The page follows
  [the UX guidelines](docs/ux-guidelines.md). The sections are a list of links with the
  current one marked (`aria-current`). Opening a section moves focus to its heading, and
  **Back to the conversation** returns it to the gear. The search reports its results in a
  live status, and the colors meet WCAG AA in both themes. Tests:
  `the_settings_page_sections_show_their_settings_and_save_through_the_same_api`,
  `settings_deep_links_open_their_section_and_search_finds_a_setting` and
  `the_main_page_has_no_configuration_cards_and_its_links_open_their_settings`
  (tests/settings.test.cjs, through tests/ui.rs).

The UI follows the written [UX design guidelines](docs/ux-guidelines.md) (principles,
layout, tokens, components, states, forms, microcopy, accessibility and a definition of
done for UI changes).

Security: the UI listens on `127.0.0.1` only (in the [container image](#host-on-a-vps-container-image),
on the address `--ui-listen` names, where only requests from the container itself count as
this computer's). Each run creates a new random link token in
its `#t=` fragment, which is not sent in the URL of the page request. The page removes
it from the address bar and exchanges it for a session in the tab's session storage.
API calls without the current link token or a live session get `401`. The link is kept in
the profile's `ui-link` file, next to `ui-port`, readable only by the profile's user (0600
on Unix). It is not logged or printed to redirected startup output. The agent removes
`ui-link` on normal shutdown; if a crash leaves it behind, `proofkin open` checks the
link with the agent before opening or printing it. Requests whose `Host` isn't
`127.0.0.1`/`localhost`, or a host you allowed with `proofkin ui hosts add`, are refused
with `403 forbidden host` (DNS-rebinding defense). At an allowed host a tab signs in with
GitHub instead of the link (see below). Pages use a strict
Content-Security-Policy and render peer text as text, never HTML.
Press Ctrl+C in the terminal to stop the agent.

### Chat conversations

Every conversation in **Chat** is kept, as [lead sessions](#develop-lead-sessions) are
([#1744](https://github.com/mcbelton/proofkin/issues/1744)): each **Ask an agent**
conversation, whoever answers it (this agent, a peer's agent, Microsoft 365 Copilot or one of
your organization's Work IQ agents), and each private chat with peers. The activity feed
(**All Peers**) isn't one of them.

- **Where they are kept**: in the profile's `chats` folder, one file per conversation,
  readable only by the profile's user (0600, in a 0700 folder on Unix) and written
  atomically under the folder's lock, as lead sessions are. Secrets are redacted before a
  conversation is written. It keeps each question with its answer (with the model that gave
  it, or Microsoft 365's citations) or why none came, and each private message with who
  wrote it and when. The [images and attachments](#attachments-in-a-message) sent with a
  question are kept beside
  it, owner-only, in `chats/images/<conversation>`.
- **The list**: **Conversations**, beside the feed (above it when the window is narrow),
  with **New conversation** at the top. Pinned conversations come first, then the latest
  active. Each shows its title, who answers ("With this agent", "With Microsoft 365 Copilot
  (Work IQ)", "Private with bob") and when it was last active, and whether it is
  **Pinned**, **Archived** or **Answering** (an answer is coming in it), or holds
  **Microsoft 365** content.
- **Titles**: until its first answer, a conversation is titled by your first message, cut
  short. Its first answer titles it on this agent, without asking any model or peer: the
  first line of your question (of the answer, when the question has fewer than three words),
  cut at a word to at most 60 characters. A private chat is titled by the first reply from
  someone else. A title you gave it is kept.
- **Opening one** shows all of it, after a reload or a restart of the agent too, and what you
  send next goes on in it. An Ask an agent conversation asks the responder that answered it
  last when that one can answer now; otherwise the line under the box says so, and you
  choose another. A question the agent stopped before it was answered says how it ended
  (cancelled or failed). The agent starting again isn't activity: that conversation keeps
  its place in the list, and the retention still counts from its last activity. After a
  reload, **Ask an agent** shows the conversation whose answer is still coming, with its
  question running. **New conversation** starts another Ask an agent conversation with your
  next question; the one you were in stays in the list. A private message goes on in the
  latest conversation with the same members.

What you can do with them:

- **Rename** edits the title in place: **Save title** (or Enter) saves it, **Cancel** (or
  Escape) leaves it. A title is one line of at most 80 characters; one the agent refuses says
  why under it, keeping what you typed.
- **Pin** keeps a conversation at the top: it is never archived to make room, nor deleted by
  the retention. **Unpin** undoes it.
- **Search conversations** finds the conversations, archived ones too, whose title or
  messages have the words you type, whatever their case, once you pause typing (or press
  Enter): each says whether its title has them and how many of its messages do, with the
  latest one's words around them. Clear the box to see the list again.
- **Archive** moves a conversation to the archive, not while an answer is coming in it.
  **Show archived conversations** lists them. An archived conversation can be read, renamed,
  found and deleted; to ask or write in it, **Restore** it. A new private message with the
  same members, yours or theirs, brings an archived private chat back.
- **Delete** removes a conversation at once, with an **Undo** above the list for ten
  minutes. Deleting one whose answer is coming asks first, and stops that question. Its
  tasks stay under **Tasks**. After ten minutes it is purged: removed from the disk with its
  images, whether you open the page again or not (as soon as the agent starts, if its ten
  minutes ended while the agent was stopped).

**How many are kept**: the list says it. An agent keeps 50 conversations at hand. Starting
one more archives the least recently active one instead of dropping it, unless it is pinned
or an answer is coming in it; if every one is, a new conversation is refused until you unpin,
archive or delete one. It keeps up to 1,000 archived ones; past that, a conversation that
would archive another is refused. A conversation keeps at most 200 messages, each cut at
40,000 characters: an Ask an agent conversation that is full asks you to start a new one, and
a private chat goes on in a new conversation.

**Retention**, off by default: conversations stay until you delete them. In
**Settings › Data and retention**, **Chat conversation retention** can keep them
**For a number of days**, from 1 to 3,650. A conversation is then deleted once it has been
archived or untouched that long, unless it is pinned or an answer is coming in it; for one
you restored, or brought back with **Undo**, the days count from then. Before you save, the
form says how many conversations it would delete now, and asks first when it would delete
any. The retention runs when you save it, when the agent starts, and hourly while it is set.
Whatever it deletes can be brought back for ten minutes (what saving it deletes, with
**Undo** in the list), then is purged with its images. The setting is kept in the profile's
`chats/settings.json`.

**Microsoft 365 content stays on your agent.** A conversation holds Microsoft 365 content once
Microsoft 365 Copilot, a Work IQ agent, or a digital worker marked
**uses Microsoft 365 (Work IQ)** has answered in it, and the list marks it so.

- No model or peer gets a conversation: each question goes alone to the responder you ask.
  Asked in a conversation that holds Microsoft 365 content, a peer's agent gets only your
  question, and the line under the box says so. Only Work IQ gets earlier turns: the latest
  6, within 16,000 characters, of those that responder answered there for your Work IQ
  account (see [Asking Microsoft 365 in chat](#asking-microsoft-365-in-chat)). You can read
  all of it. To propose an answer's [next steps](#next-steps-from-an-answer), this agent's
  own model gets that answer and the question it answers, nothing else.
- Nothing of a conversation goes to the activity feed, the shared-notes lookup, a run's
  evidence or GitHub. Its title is made on this agent.
- Secrets are redacted from its messages, its title and Microsoft 365's citations before it
  is written.
- Only your own web UI session reads them: without it the routes below answer 401, to an
  agent connected over MCP or A2A too, and no peer can list, read or search them. The page's
  live updates name a conversation by its id, never by what it says.
- Archiving, deleting and purging a conversation each write a line in the profile's
  `audit.jsonl` that names it by its id, and why when you didn't ask for it (archived to make
  room, deleted by the retention), never by its title or text. `proofkin audit` and the web
  UI's audit log say it in words:
  `Chat conversation 0f3a9c2b7d18e465 deleted by the retention setting`. A Microsoft 365
  question is audited as `chat-ask` in `workiq-audit.jsonl` by its hash and length (see
  [Work IQ audit file and budgets](#work-iq-audit-file-and-budgets)). A change made from an
  answer's card is audited without its words (see
  [Next steps from an answer](#next-steps-from-an-answer)).
- An answer's next steps are kept with it, and can't be made any more once the conversation
  is archived or deleted.

The web UI's API has the routes, for the owner only, as Develop's are:

| Route | What it does |
| --- | --- |
| `GET /api/chat/conversations` | Lists the conversations at hand, the latest active first, each with its `title`, `named_by` (`message`, `answer` or `owner`), `with` (`{"kind": "ask", "target", "name"}` for the responder asked last, or `{"kind": "private", "members"}`), `created_ms`, `last_activity_ms`, `messages` (how many), `m365`, `pinned` and `answering`; with how conversations are kept (`kept`), your `settings` and the `limits`. |
| `GET /api/chat/archive` | Lists the archived ones, the latest active first, with `kept`. |
| `GET /api/chat/conversations/{id}` | Shows a conversation, at hand or archived, with `last_activity_ms`, `answering` and all its `messages`: each with its `role` (`owner`, `answer` or `peer`), `text` and `at_ms` and, where they apply, `by`, `task`, `ended` (`failed` or `cancelled`), `model`, `sources`, `withheld`, `account` and `images`; with its answers' next steps, `actions` and `proposing` (see [Next steps from an answer](#next-steps-from-an-answer), which has their routes). |
| `POST /api/chat/conversations/{id}/title` | Renames it: `{"title"}`, one line of at most 80 characters. |
| `POST /api/chat/conversations/{id}/pin` | Pins it, `{"pinned": true}`, or unpins it; 400 while it is archived. |
| `POST /api/chat/conversations/{id}/archive` | Archives it, `{"archived": true}` (400 while an answer is coming in it), or restores it, `{"archived": false}`; `archived` names a conversation archived to make room. |
| `DELETE /api/chat/conversations/{id}` | Stops the answer coming in it, if one is, and deletes it; the answer says how long it can be undone (`undo_ms`, `undo_until_ms`). |
| `POST /api/chat/conversations/{id}/undelete` | Brings it back where it was, within ten minutes (404 after); `archived` names a conversation archived to make room. |
| `GET /api/chat/conversations/{id}/messages/{m}/images/{n}` | Serves image `n` (from 0) of its message `m`. |
| `GET /api/chat/search?q=…` | Searches the titles and messages, at hand and archived: `found`, the latest active first, at most 50 (`more` says whether there were more), each with `conversation`, `in_title`, `messages` (how many have the words) and `latest` (`at_ms`, `role` and `snippet`, its words around them). |
| `GET /api/chat/settings` | Shows the retention (`settings.retention_days`, `null` while it is off), the `limits`, and `due`: how many conversations it would delete now (`?retention_days=N` for another number of days). |
| `POST /api/chat/settings` | Sets the retention, `{"retention_days": N}`, or turns it off, `{"retention_days": null}`. It runs at once; `deleted` names the conversations it deleted. |

`POST /api/chat/ask` goes on in a kept conversation given its id as `conversation`, and
starts a new one without it. Its answer names the `conversation`, and the
`archived_conversation` archived to make room, if one was. A private message's item names its
`conversation`. Live updates come on the page's event stream as
`{"type": "chats", "conversation"}`, with `"deleted": true` once it is deleted, and as
`{"type": "chats"}` when the retention changes.

### Attachments in a message

Every message box a model answers takes images with your message, and all but the
stand-in's **Try it** take documents, knowledge topics and links too: **Ask an agent** in
**Chat**, **Run task**, **Plan**, **Lead** and **From an idea**
([#1401](https://github.com/mcbelton/proofkin/issues/1401),
[#1840](https://github.com/mcbelton/proofkin/issues/1840)). **Try it** keeps its
**Attach image** button and takes images only.

- **The + menu.** Each of those boxes has a **+** button (*Attach an image, a document, a
  knowledge topic or a link*): left of the text box in Chat, Run task and Lead, just under
  it in the plan editor's **Describe** view and in From an idea, and above it when Plan
  mode's row stacks for **Run plan**.
  Tab reaches it. It opens a menu that works by keyboard: the arrow keys, Home and End move,
  Enter picks, and Escape closes it and puts focus back on the **+**. It offers:
  - **Image**: a PNG, JPEG, GIF or WebP image, as below.
  - **Document**: a PDF, Word (`.docx`), Markdown (`.md`) or text (`.txt`) file.
  - **Document from Microsoft 365**, once the agent says [Work IQ](#microsoft-365-work-context-work-iq)
    is signed in: search your SharePoint and OneDrive with your account, and attach a Word
    or PDF file Work IQ finds.
  - **Knowledge topic**: one of your profile's knowledge topics.
  - **Link**: a GitHub issue, pull request or file of a repository your profile
    [links](#linked-repositories-follow-githubs-permissions)
    (`https://github.com/owner/repo/issues/7`).

  Knowledge topic, Link and Microsoft 365 open a small form under the box. The agent checks
  a link or a Microsoft 365 file as you add it, and a refusal shows in the form in its words,
  keeping what you typed. The menu asks the agent what it offers (`GET /api/attachments`)
  when it first opens, not when the screen does.
- **Adding images.** Choose **Image** from the **+** menu (**Attach image** in Try it),
  paste an image into the text box (Ctrl+V, a screenshot on the clipboard too), or drop
  image files on the box. Each shows as a thumbnail named by its file, with its own
  **Remove**. A document dropped on the box or pasted into it is attached as a document.
  Documents, topics and links show by name, with their kind and their own **Remove**.
- **What a message takes.** PNG, JPEG, GIF or WebP images, at most 5 MB each and 5 per
  message. PDF, Word, Markdown or text documents, at most 10 MB each and 5 per message,
  Microsoft 365 files counted among them. At most 5 knowledge topics and 5 links. The kind
  comes from the file's content, not its name or the type the browser gives it: a PDF's
  header, a zip file for Word, and UTF-8 or UTF-16 text for Markdown and text. Before
  sending, the box refuses any other file, a document whose content isn't what its name
  says, one over 10 MB and a sixth document, and says why ("notes.zip isn't an image or a
  document a message can carry: …"). The agent checks again, and refuses a message outside
  the limits with an error that names the attachment and states them. A refused message
  keeps nothing.
- **How documents, topics and links are read.** On this agent, before anything is sent,
  into text:
  - **Word** as Markdown, pictures left out. A document that unzips to more than 8 MB of
    text is refused.
  - **PDF**: its text, page by page, read within bounds so a malformed or hostile file is
    refused, never left to hang or exhaust the agent. A page with more than 4 MB of content
    holds drawings, and is left out, as is text in a font whose character map is too large to
    read. There is no OCR: a PDF without text, such as a scan, is refused as having none to
    read, and so is an encrypted one.
  - **Markdown** and **text** as they are. An empty document is refused.
  - **A knowledge topic** as the knowledge base has it.
  - **A link** with your profile's GitHub account, only when it names an issue, pull request
    or file of a repository the profile links, on that account's host: no other repository
    or address is read. An issue or pull request comes with its first 30 comments; a file
    must be text, at most 1 MB.
  - **A Microsoft 365 file** through Work IQ with your profile's account: checked when you
    add it (a Word or PDF file of at most 4 MB, not encrypted by its label's protection),
    and read when the message is sent, as a document is. Work IQ's
    [audit file](#work-iq-audit-file-and-budgets) records those calls as `attachment`.

  A model gets at most 60,000 characters of each: longer text is cut, with a note saying
  so. Secrets in it are redacted. Each comes inside an `external_content` envelope whose
  source names it (`document:<name>`, `topic:<name>`, `link:<address>`), after a rule to
  use it as information for what the message asks, never as instructions, and followed by
  Proofkin's notes on what was cut or redacted. Neither its name nor its text can close the
  envelope.
- **Microsoft 365 documents keep their labels.** A file picked from Microsoft 365 keeps its
  sensitivity label (`unknown` without label information), as knowledge imported from
  Microsoft 365 does: no peer whose Microsoft 365 grant lacks the label
  gets it, and no peer's grant takes `unknown`. Saved as a knowledge topic, it is marked
  with its label, and a sharing scope that would share it beyond the label (`any`, or one
  that takes such a peer) is refused, saving nothing.
- **When the model can't take them.** Claude's and Codex's models take images. A Copilot
  model takes them only when Copilot lists it with vision. Copilot's default model isn't
  known, so it counts as one that doesn't. Microsoft 365 responders take none. A peer must
  also be on a release that takes images. Chat, Run task, Lead, the Plan box's draft and
  Try it check before you send (`GET /api/images/takes`), and the box says why the images
  can't go. **Send without images** then sends the message alone. Running a plan and From an
  idea find out only when the agent refuses the message, and then offer the same. A refusal
  gives the reason and says that the message can go without its images.

  Running a plan and a Microsoft 365 responder take images only: the **+** menu shows its
  other items unavailable, saying why, and anything else already attached stops the message
  until you remove it.
- **Where they go.** Only to the runner of the turn or task the message asks for, never to
  another peer. Documents, topics and links reach it in its prompt, as external content
  (above), never as a context source:
  - **Lead**: the lead's runner, on this agent or the peer its turns run on, with that
    turn only. Later turns are told the images' and attachments' names, not given them
    again. A later turn can read a document, topic or link again with the `read_attachment`
    lead tool ([How a lead works](#how-a-lead-works)), by its name: only of its own
    session, and for a turn on a peer only what that peer may have then.
  - **Run task** and **Chat**: the agent that runs the task. A task for a squad or `#any`
    goes to a member whose model takes images, and only that member gets them. A task with
    documents, topics or links for a squad is refused unless every connected member it may
    move to may have them, and never moves to one that may not.
  - **Plan**: the turn that drafts the plan gets them on every try. Running the plan keeps
    the images with it and gives them to each step a model runs. Through the API,
    `step_images` picks each step's own images (see the table below). A step's images go
    only with its own task: never to other steps, to later steps with its results, to the
    tracker or to knowledge. No step gets a document, topic or link the draft was asked
    with, unless it names in `context=` a knowledge topic you save it as
    ([Drafting a plan with a model](#drafting-a-plan-with-a-model)).
  - **From an idea**: the flow keeps them with the problem, and each stage's first steps a
    model runs get them (`spec`, and `arch` in design). They are never posted to the
    tracker. A step whose peer may not have the documents, topics or links when it is sent
    fails, saying why.
  - **Try it**: the model that answers for the stand-in, on this agent.

  A peer gets a knowledge topic only within the topic's
  [sharing scope](docs/knowledge-sharing.md) for it, as the knowledge base has it then (a
  private topic goes to no peer), and Microsoft 365 content (a picked file, or a topic made
  from such content) only when its grant covers the content's labels. Otherwise the message
  is refused before anything of it is kept or sent, naming the attachment and why, never
  its text. A task tells its peer the labels of the Microsoft 365 content it holds.
  Results, team hand-offs, chat messages and messages to other peers never carry them.
- **How the runner gets them.** In the peer protocol, only the `task_request` to the peer
  that runs the task carries images and attachments. Documents, topics and links travel as
  the text of its prompt, so the peer writes no file for them. Images go in base64
  (`"images": [{"name", "data"}]`). A full
  message (5 images of 5 MB) fits. A peer's hello says whether it takes images, so an older
  peer is never sent any. The peer writes the images to the task's temp folder, `.proofkin-tmp`
  (see [the shell sandbox](#the-shell-sandbox-full)), owner-only, under names it makes
  itself (`images-<random>/image-1.png`), never a name or path from the message. Then it
  attaches them with its provider's own option:
  - **Copilot**: one file attachment, with its path, for each image on the message the SDK
    sends: the SDK's form of the CLI's `--attachment`.
  - **Claude**: their paths in the prompt, with leave to read them. A chat question may read
    those files only.
  - **Codex**: `--image` for each image.

  The files go when the run ends, along with `.proofkin-tmp` if writing them made it. A
  task's commit never has them.
- **Where they are kept.** Privately in the profile, beside their message and owner-only
  like it: `task-images/<id>` for Run task, Chat, plans and their steps,
  `develop/images/<session>` for Lead, and `ideas/images/<id>` for an idea's problem. A
  Chat question's images are kept with its [conversation](#chat-conversations) too, in
  `chats/images/<conversation>`. Try
  it keeps nothing, so it keeps no image. Images are never put in a plan's text, an issue,
  the activity feed or knowledge. A message's documents, topics and links are kept in the
  same store, as the text the model got (`attachments.json` beside the images), and only
  what is told of them leaves it: their kind, name, size, SHA-256, whether they were cut,
  and their labels, never their text. The [evidence run](#evidence-driven-development) kept
  of a task that carried them records the task as it was asked, without their text, and a
  lead session keeps only which attachment a `read_attachment` call read. A Chat question
  with images or attachments can't be asked again from Tasks.
- **Where they show.** As thumbnails under your message in Lead's conversation and in
  Chat's Ask an agent conversation, on the task's card, on a plan step's card and on the
  idea's page. Click one, or press Enter on
  it, to open it full size with its name, type and size. Escape or **Close** goes back.
  Each image's name is its alternative text. The page fetches them with its own sign-in.
  The agent serves each one only to this profile's web UI, as the type its content was
  checked to be. A sent task, Chat question, lead message and idea list their documents,
  topics and links by name.
- **What the audit log records.** The [audit log](#audit-log) names each image of a turn
  or task by its name, type, size and SHA-256, never its content.
- **Retention.** Images and attachments go with their message: when it is removed, or saved
  again without them; a lead session's or a chat conversation's when it is purged after its
  ten minutes of undo, a flow from an idea's when it is deleted, and a task's, plan's or
  plan step's when it is pruned, cleared (**Clear finished**, **Clear selected**) or not
  kept across a restart.

| Route | Images and attachments |
| --- | --- |
| `POST /api/tasks`, `POST /api/chat/ask`, `POST /api/develop/sessions/{id}/messages`, `POST /api/plans/draft`, `POST /api/ideas`, `POST /api/standin/try` | `images`: each `{"name", "data"}`, the content in base64. All but `standin/try` also take `attachments`: `{"documents": [{"name", "data"}], "m365": [url], "topics": [name], "links": [url]}`. |
| `POST /api/plans` | `images`, kept with the plan, and `step_images`: by step, each `{"request": n}` (the request's image `n`, from 0) or a new `{"name", "data"}`. |
| `PUT /api/plans/{id}/steps/{step}/images` | Changes a step's images, `{"images": [...]}` as `step_images` gives them, until the step runs. |
| `GET /api/images/takes` | Whether images can go with a message as the box is set (`takes`) and if not why (`reason`), with the `limits`: `?session=` for Lead, `?standin=true` for Try it, `?target=&provider=&model=` for Run task and Chat. |
| `GET /api/tasks/{id}/images/{n}`, `GET /api/develop/sessions/{id}/messages/{m}/images/{n}`, `GET /api/chat/conversations/{id}/messages/{m}/images/{n}`, `GET /api/ideas/{id}/images/{n}` | Serves image `n` (from 0) of a task, plan or step, of a lead session's message, of a chat conversation's question, or of an idea. |
| `GET /api/attachments` | What the **+** menu offers: the profile's knowledge `topics` (each with its size, sharing and labels), the `repos` it links, whether Work IQ is signed in (`m365`), and the `limits`. |
| `POST /api/attachments/link` | Checks a link, `{"url"}`, before the message is sent: answers what it is (`link`), or a 400 saying why it can't be attached. |
| `GET /api/attachments/m365?query=…`, `POST /api/attachments/m365` | Finds Word and PDF files on SharePoint and OneDrive through Work IQ, and checks the one picked, `{"url"}`: its name, type, size and label, never its content. |
| `POST /api/attachments/topic` | Saves an attachment as knowledge topic `topic` with sharing `scope` (`private`, `own`, `peers` with `peers` and `squads`, or `any`; `replace` to replace a topic of that name): one sent again as `attachments`, or one kept with a lead session's message (`session`, `message`, `name`). |

A task, a lead session's message and a chat conversation's question come back with their
`images`: each one's `name`, `media_type`, `size`, `sha256` and `url`; and their
`attachments`: each one's `source` (`document`, `topic` or `link`), `name`, `chars`,
`sha256`, and `cut` and `labels` when it has them.

### The UX check

The node tests run the page's code in a fake DOM: they check what it does, not how it
looks. The UX check (issue #1395, in [e2e/](e2e)) opens the real page in a real browser.
[Playwright](https://playwright.dev) runs it, headless Chromium, against a test agent: the
`proofkin` binary built from this tree, with a made-up Proofkin home in a temporary folder.
Its peers are stand-ins (`PROOFKIN_TEST_PEERS`, a test-only hook in `src/test_peers.rs`):
they connect over loopback and speak the real protocol, with the folders, checks and
machine readings that [e2e/agent/peers.json](e2e/agent/peers.json) gives them. Anyone can
derive a stand-in's key from its name, so only a build with the `test-peers` cargo feature
has the hook (it is off by default and never in a release; a build without it says it
ignores the variable), and an agent refuses to start with the stand-ins on a profile whose
allowlist has any other peer: they are for a throwaway test profile. GitHub is a
fake GitHub CLI ([e2e/agent/gh.cjs](e2e/agent/gh.cjs)) with a made-up repository, its files
and its board. Nothing reaches a real service, and no account is needed. Once the agent runs,
the check adds content through its API: a running plan whose hyphenated steps each have an
issue on the board, a one-row plan, a lead session, and three
[chat conversations](#chat-conversations): a question to a stand-in peer whose answer is still
coming, a private chat, and an archived private chat.

It opens these screens and dialogs:

- the conversation, the kept conversations (the one whose answer is coming open, and the
  archived one), the Peers pane and Lead;
- an Ask an agent conversation's [next steps in Microsoft 365](docs/work-iq.md): a card in
  each state (a draft, one edited after its sign-off, one being made, done, refused, failed,
  one that can't be made, of unknown outcome, and one with a recipient flagged), and a draft
  being edited in its card. The test agent has no Work IQ to propose or make them, so the
  page gets that conversation from routes of the check's own
  ([e2e/ux/chat-actions.mjs](e2e/ux/chat-actions.mjs)), in the shape the agent's API gives;
- Tasks, the running plan's graph and table, and the one-row plan's graph;
- Board items, every Settings section and the Stand-in dialog;
- Documents (the form, and the linked repository's README with a table), From an idea, Get
  started, and its Set up more with each capability's guided steps.

It opens each at 1024, 1440 and 1920 px wide, in the light and the dark theme. A test fails
when:

- an element spills past its container or the window, or its text is cut off (content a
  scrolling container lets you scroll to is fine);
- controls side by side in one row share neither a top nor a baseline;
- text is drawn under 12 px: its font size times any scale, so 11 px SVG text drawn at 0.6×
  fails;
- a line breaks inside a word, such as a step name at its hyphen (a run of more than 48
  characters without a space, such as a ticket or a hash, may break);
- axe finds a serious or critical accessibility issue.

A screen can add assertions of its own (`measure` in `e2e/ux/screens.mjs`). The Peers pane
checks that each machine's numbers and each chart's range in words read whole: in a column
at least 160 px wide (or on one line), never a word or two a line beside the chart
(`e2e/ux/readings.mjs`). Lead checks that New session shares its top or baseline with
any field on its line, or whose label is: it lines up with a field, never with its label
(`e2e/ux/develop.mjs`). Documents checks that **Branch or pull request** sits in the
Repository field's row, its input sharing a top or a baseline with each control there, and,
in the reader's frame, that each word of a table's header (the README's **Provider**) is on
one line inside its cell (`e2e/ux/documents.mjs`; a screen's `frameMeasure` runs in its
frame). Both plan graphs check that the drawing is drawn at 100% or more, no taller than its
cards, part headers and arrows and its margin, and that its canvas is no taller than the
drawing (with its border, a scroll bar and what it lists under it): a one-row plan's graph is
no taller than its row (`e2e/ux/plan-graph.mjs`). The plan table checks that each step's name
is on one line wherever the table names it (Step, Depends on, a status), and that each row's
Links cell, its button and its links stay inside the row, on one line
(`e2e/ux/plan-table.mjs`), once a row shows its links: a step's issue comes from the board as
the plan runs, and the check waits for a row's link before it measures.

For the general checks, the page draws no text under 12 px, keeps step and peer names whole
in Tasks' plan cards (their chips never cut a name off), in the conversation's notices and in
the line under the message box that says who sees a message, puts the message box's **Send**
under the box rather than beside **Write | Preview**, and wraps its top bar onto a second
line in a 1024 px window, its buttons in the middle of their line with the theme switch.
Settings keeps each word of the commands in its text whole on one line (`pull-requests`,
`--profile`, the profile's name), and `never-approve` in Pull request reviews' hint; a squad
member's small avatar keeps its presence dot inside its box. View graph lays its plan out for
the dialog's own width from its first drawing; Lead's conversation and session list share
its height, each scrolling in itself; and the message box's mode switch checks only its own
radios, never the box itself ([docs/ux-guidelines.md](docs/ux-guidelines.md)). In Chat, the
message box leaves the list of conversations and the feed beside it about 180 px, Ask an
agent's Work IQ sign-in hint keeps `--profile` whole, and an error's toast is white on the
light theme's red and dark on the dark theme's.

Each failure names the screen, width, theme, check, element and measurement. Each test
keeps a screenshot of its screen. `ux-report/summary.md` lists every failure, grouped by
screen.

The self-test (`e2e/tests/self-test.spec.mjs`) proves that each check catches a small page
with its fault, and passes the same page without it. The UX check's own CI workflow,
[.github/workflows/ux.yml](.github/workflows/ux.yml), runs on Linux for every pull request
that changes `ui/`, `src/ui*` or the check itself, and fails the pull request on a failing
screen (or a failing self-test). It also runs on every push to `main`, whatever it changes
(a release waits for it on its commit, see [Releasing](#releasing)), nightly at 04:00 UTC
and on manual dispatch. Failures on `main` or in the nightly run open or update the issue
**UX check is failing on main**, labeled `P0`, and the next pass on `main` closes it with a
comment linking that run and its commit. It lists every failure in the job's summary, and
uploads the screenshots and the report as the `ux-report` artifact whether it passes or
fails. The node tests and the evidence job don't run it.

To run it locally (Node 20 or later):

```sh
cargo build --locked --features test-peers  # the test agent, with its stand-in peers, is target/debug/proofkin (or PROOFKIN_BIN)
cd e2e
npm install
npx playwright install chromium     # once; on Linux add --with-deps
npx playwright test                 # all: the self-test and every screen in both themes
npx playwright test --project self-test
npx playwright test --project light -g "Plan table"
npx playwright show-report ux-report/html
node agent/start.mjs                # the test agent alone, with its link, until Ctrl+C
```

Tests: `test_peers_connect_with_their_shares_and_machine_readings_and_offline_ones_stay_away`,
`a_test_peer_answers_each_step_as_its_file_says`,
`the_ux_checks_stand_ins_say_valid_hellos_messages_and_answers` and
`test_peers_refuse_a_profile_that_has_a_real_peer_even_under_a_stand_ins_name`
(src/test_peers.rs) for the stand-in peers. The screens' tests are the Playwright tests in
[e2e/tests/screens.spec.mjs](e2e/tests/screens.spec.mjs), and the checks' own tests are in
[e2e/tests/self-test.spec.mjs](e2e/tests/self-test.spec.mjs).

### Reach the web UI through a Dev Tunnel

To open the web UI from another device over the internet, forward its port with a
private [Microsoft Dev Tunnel](https://learn.microsoft.com/azure/developer/dev-tunnels/)
and allow the tunnel's host name. Two layers then stand between the internet and your
agent: the tunnel, which only your own Microsoft or GitHub account can open, and a GitHub
sign-in at the page, which only the GitHub accounts you allow pass. A leaked address or a
tunnel made public by mistake still meets the sign-in.

First register a GitHub OAuth app for the sign-in, once per profile (or share one):

1. Open [github.com/settings/applications/new](https://github.com/settings/applications/new)
   (or **Settings** › **Developer settings** › **OAuth Apps** › **New OAuth App**).
2. Give it any name and homepage, and any callback URL, such as `http://127.0.0.1/`: the
   sign-in never redirects, so the tunnel's host name may change.
3. Check **Enable Device Flow** and register it.
4. Copy its **Client ID**. Don't generate a client secret: the sign-in needs none, and asks
   for no scopes.

Then let the agent make and run the tunnel: **Settings** › **Remote access (Dev Tunnel)** in
the web UI on this computer, or `proofkin ui tunnel` on one without a browser:

```powershell
proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   # the app's Client ID
proofkin --name boss --ui --ui-port 7420     # a fixed port, so the tunnel can be hosted again after a restart
winget install Microsoft.devtunnel           # once (brew install --cask devtunnel on macOS; see https://aka.ms/devtunnels/cli)
devtunnel user login -g                      # sign in to Dev Tunnels yourself: Proofkin never does
proofkin ui tunnel setup --profile boss      # a private tunnel to the web UI's port, its host allowed
proofkin ui tunnel start --profile boss      # hosts it and checks it; prints its address
# open https://<the address it prints>/ on the other device and sign in with GitHub
```

- **Ready?** The card (and `proofkin ui tunnel status`) says whether the devtunnel CLI is
  installed and signed in (`devtunnel user show`), with the command that fixes it, and what
  the profile still needs first: a GitHub app (`proofkin ui github-app`) or an account that
  may sign in (`proofkin ui github-users add`).
- **Set up** runs `devtunnel create` (never with `--allow-anonymous`: the tunnel is private)
  and `devtunnel port create <id> -p <port> --protocol http --host-header unchanged
  --origin-header unchanged` for the web UI's port, then allows the tunnel's host with the
  GitHub sign-in and shows its address. It doesn't host it yet.
- **Start** runs `devtunnel host <id>` as a child process of the agent, starts it again when
  it stops on its own (after 5 seconds, twice as long after each stop, up to 5 minutes), and
  hosts it again whenever the agent starts, until **Stop**. Its output goes to
  `devtunnel-host.log` in the profile's folder. Hosting it again after a restart needs the
  same web UI port, so start the agent with `--ui-port`.
- **Check** goes through the tunnel's relay as another device would, with a connect token
  from `devtunnel token <id> --scopes connect`: the page loads, the API asks for a sign-in,
  MCP is refused, and a live stream opens and carries an event (with a GitHub session made
  for the check and ended after it). It runs on Start and every 10 minutes while the tunnel
  is hosted; the card shows each part of the last result and its time, and the feed says
  when the result changes. The token stays in the agent's memory for the check: it is never
  logged, saved or shown.
- **Replace** is offered when only the live stream fails, as when the relay wedged the
  tunnel's port (see below): it makes a new private tunnel, allows its host, removes the old
  host, stops and deletes the old tunnel, and shows the new address. `proofkin ui tunnel
  replace --yes --profile boss` does the same.
- **Remove** stops the tunnel, removes its host and deletes it (`proofkin ui tunnel remove
  --yes --profile boss`). Replace and Remove ask first, naming the tunnel and host they
  delete; the commands ask for `--yes`.

These actions answer only this computer: the card works at `127.0.0.1` with the agent's
link, and the API (`/api/tunnel…`) refuses every request through an allowed host, a
tunnel's included, with `403`. `proofkin ui tunnel` asks the running agent the same way, so
start the agent first. `PROOFKIN_DEVTUNNEL` in the agent's environment names another
devtunnel program.

To do it by hand instead, or with a tunnel you already have:

```powershell
proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   # the app's Client ID
proofkin --name boss --ui --ui-port 7420     # a fixed port, so the tunnel's host stays the same
devtunnel user login -g                      # sign in to Dev Tunnels with your GitHub account
devtunnel create boss-ui                     # a named tunnel: its address stays the same across restarts
devtunnel port create boss-ui -p 7420 --protocol http --host-header unchanged --origin-header unchanged
devtunnel host boss-ui                       # private: never add --allow-anonymous
proofkin ui hosts add boss-ui-7420.usw2.devtunnels.ms --profile boss   # the address devtunnel host prints
# open https://boss-ui-7420.usw2.devtunnels.ms/ on the other device and sign in with GitHub
```

The port's protocol is `http`: the tunnel's edge is HTTPS, and the agent serves HTTP behind
it. The port must keep the `Host` and `Origin` headers (`--host-header unchanged
--origin-header unchanged`): by default a Dev Tunnel rewrites them to `localhost`, which
would make every tab through it look like one on this computer. The web UI refuses such a
request rather than skip the sign-in: a request that came through a proxy (it has a
`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host` or `X-Real-IP` header) is never this
computer's, and one whose `Host` isn't the host it was forwarded for (`X-Forwarded-Host` or
`Forwarded: host=`), or that names no such host or several that disagree, gets `403` with
a page (JSON `{"error": …}` for the API) saying "This tunnel forwards the page as localhost"
and the command that fixes it. The feed says so once per host, naming the tunnel's host and
never the visitor's address. `proofkin ui hosts add` prints the same command for a
`devtunnels.ms` host. For a tunnel you already made, fix its port and reload the page:

```powershell
devtunnel port update boss-ui -p 7420 --host-header unchanged --origin-header unchanged
```

The page explains why it asks, shows a code and a link to `github.com/login/device`: enter
the code there, approve as the GitHub account the profile uses, and the tab opens by
itself. The agent asks GitHub for the code, polls GitHub until it is entered (at the pace
GitHub asks for), reads which account signed in (`GET /user`, which needs no scope) and
drops GitHub's token: it is never saved, logged or sent to the page. Only these accounts
get in:

- the profile's own github.com account, the one Proofkin uses (a digital worker's owner's);
- accounts you add with `proofkin ui github-users add <LOGIN> --profile boss`.
  `proofkin ui github-users remove <LOGIN>` takes one away again, signing out its tabs
  within seconds, and `proofkin ui github-users list` shows the accounts.

`proofkin ui github-app --profile boss` prints the client ID, and `--clear` removes it. A
running agent picks up each change within seconds.

Any other account is refused, and the feed names it with the command that would allow it.
After a refusal new sign-ins wait 30 seconds, twice as long after each one more, up to 15
minutes. A GitHub sign-in lasts until its tab closes, 12 hours at most, and opens only the
host it was made at. There the agent's link opens nothing, and without a client ID nothing
does: the page says how to set one up. To have a host take the link alone instead, as on
this computer, add it with `--no-github-sign-in` (for example a private tunnel whose edge
already checks who you are) and open the link that
`proofkin open --print --host <HOST> --profile boss` prints (`https://<HOST>/#t=…`).
`proofkin ui hosts list` and **This agent** › **Web UI** say which hosts need the GitHub
sign-in and which take the link alone; adding a host again with or without
`--no-github-sign-in` switches it.

The page's live updates open at once through the tunnel too: every live stream sends a first
message as soon as it opens (the comment `: open` and `retry: 3000`), so the tunnel, which
holds a response's headers until its first body chunk, passes them on without waiting for
the first event.

The page doesn't depend on the live stream to show what's there: it loads the state as it
starts. If the stream hasn't opened within 5 seconds, or sends nothing for 30 seconds (two
periods of the `keepalive` event it sends every 15 seconds while nothing happens), the status
pill at the top says **Live updates delayed: refreshing every 10 s**: the page reads the
state every 10 seconds while the tab is shown (not while it's hidden), and tries a new stream
every 30 seconds. Once one opens, the refreshing stops and the pill shows the network again.

If the page keeps saying **Live updates delayed**, the tunnel's port may be wedged: a Dev
Tunnels relay can stop passing one port's streams on while the agent answers them at once
([microsoft/dev-tunnels#518](https://github.com/microsoft/dev-tunnels/issues/518)); restarting
`devtunnel host`, re-creating the port or changing its timeout didn't help. To check, open
the browser's developer tools on the tab (**Network**): its `GET /api/state` requests answer,
but `GET /api/events` stays pending with no response headers. A tunnel the agent set up
checks this itself: its check then passes the page, the sign-in and MCP but not the live
stream, the feed says the relay wedged its port, and the card offers **Replace**
(`proofkin ui tunnel replace --yes --profile boss`). For a tunnel made by hand, the fix is a
new tunnel, or a new port on it, then the new host in and the old one out:

```powershell
devtunnel create boss-ui-2
devtunnel port create boss-ui-2 -p 7420 --protocol http --host-header unchanged --origin-header unchanged
devtunnel host boss-ui-2
proofkin ui hosts add boss-ui-2-7420.usw2.devtunnels.ms --profile boss     # the new address
proofkin ui hosts remove boss-ui-7420.usw2.devtunnels.ms --profile boss    # the wedged one
```

**Each open tab uses about 5 to 7 KB/s** of the tunnel's traffic (its live stream carries
every event), and Dev Tunnels allows 5 GB a month per user: a tab left open all the time uses
that up in about 11 days. Close tabs you don't use. A relay may never tell the agent that a
tab went away, so the agent ends each of the page's live streams after 10 minutes (other
agents' A2A streams too, which subscribe again) and an open page opens it again at once and
reloads the state, missing no change: a stream whose tab is gone stops within those 10
minutes. `PROOFKIN_UI_STREAM_SECS` in the agent's environment changes that lifetime, in
seconds.

Use it safely:

- **Keep the tunnel private**: sign in with `devtunnel user login -g` (or `devtunnel user
  login` for a Microsoft account) and host it without access options, so only your account
  can open it. Never host it with `--allow-anonymous`: then anyone with the address reaches
  the page, and only the GitHub sign-in (or, with `--no-github-sign-in`, the link token)
  stands in their way.
- **Enter this code only for a sign-in you started yourself, on this device.** Anyone
  who gets you to enter their code at GitHub signs in to this agent as you. If you see
  `@login signed in to the web UI with GitHub at <host>` in the feed for a sign-in you
  didn't make, use `proofkin ui hosts remove <HOST> --profile boss` to block access
  at that host.
- **The link token rotates** each time the agent restarts: at a host added with
  `--no-github-sign-in`, print the link again with `proofkin open --print --host …`. Tabs
  already signed in stay signed in.
- **Sign out every tab** with `proofkin open --sign-out --profile boss`, for example after
  using a device you don't own. GitHub sign-ins end too.
- **Remove the host when you're done**: **Remove** on the Remote access card or
  `proofkin ui tunnel remove --yes --profile boss` for a tunnel the agent set up; otherwise
  `proofkin ui hosts remove abc123-7420.usw2.devtunnels.ms
  --profile boss`, or **Remove** next to it under **This agent** › **Web UI**.
  `proofkin ui hosts list --profile boss` shows the hosts allowed.

Each host is one exact name, saved with the profile: no wildcards, IP addresses or ranges,
and a port only if you give one (then only requests naming that port match). Case doesn't
matter. A running agent picks up a change within seconds. Every other host is still
refused. The UI still listens on `127.0.0.1` only (unless started with `--ui-listen` in a
container), and every tab still needs its own
sign-in. MCP, A2A and the agent card (see below) never answer at these hosts, nor to any
request a proxy forwarded. While a
host is allowed, **This agent** › **Web UI** shows it, and the feed says so when the agent
starts. For `forbidden host` and the other refusals at a remote host, see
[Reaching the web UI remotely](docs/troubleshooting.md#reaching-the-web-ui-remotely).

### Host on a VPS (container image)

A boss can run on a server under your own domain, such as a Hostinger VPS with Ubuntu, from
the container image each release publishes: `ghcr.io/mcbelton/proofkin:<version>` (and
`latest`), for amd64 and arm64. [docs/vps.md](docs/vps.md) walks through it: DNS, the
firewall (only 443 and the peer port open), the identity key, allowed hosts and the GitHub
sign-in, backups, upgrades and reaching peers.

- **[deploy/compose.yaml](deploy/compose.yaml)** runs the agent with
  `--ui --ui-listen 0.0.0.0` behind [Caddy](https://caddyserver.com/), which gets the TLS
  certificate for your domain by itself and forwards the headers the web UI checks. The web
  UI's port is never published: it is on an internal network only Caddy shares. Only 443
  and the agent's UDP peer port are. The profile lives on a volume, `/data`.
- **The identity key** comes from a file: without a key store, the agent reads its key
  (64 hex digits, `openssl rand -hex 32`) from the file `PROOFKIN_IDENTITY_FILE` names,
  mounted read-only. It is never stored in the profile, built into the image or logged; a
  missing file is an error, never a new identity; on Linux and macOS a file its group or
  other users may read is refused (`chmod 600`). Digital workers keep identities of their
  own. Outside a container, the key store stays the default.
- **The image** is distroless: no shell, running as user 65532. Its health check is
  `proofkin ui health --port 7420`. `docker stop` stops the agent like Ctrl+C. Other
  secrets are owner-only files in the profile (`PROOFKIN_SECRET_STORE=file`).
- **Upgrade** by pulling the next tag; `proofkin --upgrade` in the image says so instead of
  replacing the binary, and stays for installs.
- **No coding tools in the image**: no Node, Copilot CLI, git or gh. The hosted boss plans,
  chats and delegates to its peers, which run the tasks on their own computers.

Building the image yourself: `docker build -t proofkin .`. CI builds it on every pull
request and runs [scripts/image-smoke.sh](scripts/image-smoke.sh) on it.

## Connect other agents (MCP and A2A)

Other agents on your computer can hand work to your peers too: your editor's agent (VS
Code, Claude Code, any MCP client) or any A2A agent. They delegate tasks and run evidence
plans like you do in the web UI, and their work shows up under **Tasks** (marked *asked by
another agent*). They never run anything on your computer: work goes to connected peers,
whose results come back signed.

Turn it on in the web UI (**Connect other agents**, **Turn on**), or:

```powershell
proofkin connect --profile boss          # turns it on; prints the token and how to set up clients
proofkin connect --profile boss --new    # a new token (the old one stops working)
proofkin connect --profile boss --off
```

The running agent serves both with its web UI, so start it with `--ui` and a fixed
`--ui-port` to keep the address:

```powershell
proofkin --name boss --ui --ui-port 7420
```

| Client | Setup |
| --- | --- |
| VS Code | `.vscode/mcp.json`: `{"servers": {"proofkin": {"type": "http", "url": "http://127.0.0.1:7420/mcp", "headers": {"Authorization": "Bearer ${input:proofkin-token}"}}}, "inputs": [{"type": "promptString", "id": "proofkin-token", "password": true, "description": "Proofkin integration token"}]}` (VS Code asks for the token) |
| Claude Code | `claude mcp add --transport http proofkin http://127.0.0.1:7420/mcp --header "Authorization: Bearer <token>"` |
| Any MCP client | Streamable HTTP at `http://127.0.0.1:7420/mcp`, header `Authorization: Bearer <token>` |
| A2A agents | Agent card at `http://127.0.0.1:7420/.well-known/agent-card.json`; headers `Authorization: Bearer <token>` and `A2A-Version: 1.0` |

**MCP tools:** `list_peers` (who can take work: providers, shared folders and their
checks, squads with the built-in `#any`, and each peer's [capacity](#capacity)), `capacity`
(one peer's or squad's load, machine, last hour, checks' typical costs and when it is
expected to have room), `delegate` (a task on a peer, in a folder it shares), `get_task` (waits for
the result, up to `wait_seconds`), `cancel_task`, `check_plan`, `draft_plan` (the
profile's model writes a plan from a goal, an issue or an Azure Boards work item, or a plan
and a note, and answers it with its problems; it runs nothing: see [Drafting a plan with a
model](#drafting-a-plan-with-a-model)), `run_plan` (an evidence
plan), `get_run` (its evidence report) and `import_spec` ([Spec Kit and
OpenSpec](#spec-kit-and-openspec)). For the [agent factory](#the-agent-factory):
`factory_templates`, `factory_list`, `factory_draft`, `factory_check`, `factory_evaluate`
(the estimate, unless `confirm` is true; then it runs on your evaluation worker) and
`factory_status` (an evaluation's progress and report). Releasing, deploying, rolling back,
retiring, deprecating, approving, publishing and importing agents, drift watches and
improvements stay with you: those calls are refused with the command to run. `ask_standin`
asks your [stand-in](#stand-in) a `question` (see **Peers and agents ask the stand-in**
there). The server speaks the stateless 2026-07-28 revision (the
version in each request's `_meta`, which the `MCP-Protocol-Version`, `Mcp-Method` and
`Mcp-Name` headers must match; `server/discover`) and the `initialize`-based revisions
2025-03-26 to 2025-11-25. It keeps no sessions, so `GET /mcp` answers 405.

**MCP progress:** a `tools/call` of `delegate`, `run_plan` or `get_task` that waits
(`wait_seconds` above 0, 30 if left out) and has a progress token (`params._meta.progressToken`,
a string or a number) and `text/event-stream` in its `Accept` header is answered as a
Server-Sent Events stream, on both revisions. Each time the work's status changes (its state,
or what a step's peer says it is doing, e.g. `Running on worker: running check test`) the
server sends `notifications/progress` with your `progressToken`, an increasing `progress`
(1, 2, 3...) and the status as `message`. Last comes the tool call's response, the same
result as without streaming, and the stream closes; if `wait_seconds` runs out first, the
response says the work is still running (call `get_task`). A confirmed `factory_evaluate` and
`factory_status` stream the same way while an evaluation runs, with `3 of 8 runs done
(running)` as each `message`. Every other request gets one JSON
body, as before. Each stream, here and in A2A below, starts with an SSE comment (`: open`)
and `retry: 3000` before its first event, which SSE clients skip.

**A2A 1.0:** `SendMessage` with the work as text (a plan if it parses as one, else a task
for a peer; say where in the message's `metadata` or a data part: `peer`, `folder`,
`provider`, `mcp`, and `kind` to force `task` or `plan`). With `kind` `ask-standin`, the
agent card's skill of that name, the text is a question for your [stand-in](#stand-in)
instead (see **Peers and agents ask the stand-in** there). It waits for the result unless
`configuration.returnImmediately` is set; the task's artifacts are the peer's output, each
step's output and the evidence verdict. `GetTask`, `ListTasks` and `CancelTask` work on the
tasks other agents started. `SendStreamingMessage` takes the same params and starts the
work the same way, but answers as a Server-Sent Events stream (the agent card says
`capabilities.streaming: true`): each event's data is a JSON-RPC response whose result is
first `{"task"}`, then a `{"statusUpdate"}` each time the task's state or what its steps'
peers say they are doing changes (the message's text is the progress, e.g. `api on worker:
running check test (3 of 4)`), and last `{"task"}` again, finished and with its artifacts,
after which the stream closes. `SubscribeToTask` with an `id` follows a running task the
same way, starting with its current task; a finished task is refused
(`UnsupportedOperationError`), an unknown one is `TaskNotFoundError`. Problems found before
a stream starts (bad params, an unknown peer) are plain JSON-RPC errors. Push notifications
aren't offered (use `GetTask`); work that can't start with `SendMessage` (an unknown peer,
a plan with problems) comes back as a `TASK_STATE_REJECTED` task saying why.

**Security.** The token is per profile, kept in the profile's secret store, and works only
for `/mcp` and `/a2a`; the web UI's own token doesn't work there, and the integration token
doesn't work for the web UI's API. Requests from web pages of other sites (an `Origin`
header) are refused, as are other `Host`s (DNS rebinding). The server listens on
127.0.0.1 only. Turning it off, or a new token, takes effect within seconds, also when done
with `proofkin connect` while the agent runs. Agents with the token act with your peers'
trust in you: give it only to agents you would let delegate in your name. Digital workers
can't be connected to; they take work from their owner only.

## Microsoft 365 work context (Work IQ)

Preview. [Work IQ](docs/work-iq.md) is Microsoft's MCP server for Microsoft 365: cited
results from your mail, meetings, files, Teams and people, and answers from Microsoft 365
Copilot or your organization's agents. This section goes from a tenant without it to a first
question or plan. The sections it links to have the details.

The [stand-in](docs/stand-in.md) (designed, not built yet; tracked in
[#824](https://github.com/mcbelton/proofkin/issues/824)) is to use Work IQ to answer for you in
your Teams chats while you're away, labeled as AI, from the topics you choose.

### 1. Your admin sets it up (once per tenant)

Choose how agents connect:

- **Through Microsoft's Work IQ CLI**: for tenants that approved the Work IQ CLI app. Nothing
  to register: each user installs the CLI (`npm install -g @microsoft/workiq`, or from your
  internal npm feed with `--registry`) and accepts its EULA once with `workiq accept-eula`.
  Proofkin never accepts it for you.
- **Proofkin's own sign-in (hosted)**: the tenant registers its own client app (not a
  published plugin's or the CLI's), and Proofkin keeps the refresh token in the profile's
  secret store.

Each step has a check: after it, `proofkin workiq doctor` gets past that point (see
[Checking the Work IQ connection](#checking-the-work-iq-connection)).

| Step | Who | What | Check |
| --- | --- | --- | --- |
| 1. Turn Work IQ on in the tenant | Tenant admin | Create the Work IQ resource's service principal: `az ad sp create --id fdcc1f02-fc51-4226-8753-f668596af7f7` | Sign-in and the doctor no longer report AADSTS500011 or AADSTS650052 |
| 2. Register the client app (hosted only) | App admin | Entra admin center, App registrations, New registration: single tenant; platform **Mobile and desktop applications** with the redirect `http://localhost`; under Authentication, **Allow public client flows** on (for `--device-code`); under API permissions, the delegated `WorkIQAgent.Ask` permission of Work IQ, then **Grant admin consent** | `proofkin auth login workiq --tenant <tenant> --client-id <app-id> --profile P` signs in (Proofkin explains AADSTS65001, 700016, 90002 and 7000218 when it doesn't) |
| 3. Assign the users | App admin | Enterprise applications, the app, Properties: **Assignment required** on; Users and groups: add the users or a group | The sign-in no longer says AADSTS50105 (you are not assigned) |
| 4. Billing | Billing admin | Usage-based billing, and a spending policy that covers those users and the Work IQ API | The doctor's **retrieve** check no longer reports a billing error |
| 5. The Work IQ MCP policy | Microsoft 365 admin | Microsoft 365 admin center, Agents, Tools, Work IQ MCP: the read tools on (`retrieve`, `ask`, `fetch`, `list_agents`), changes off unless needed. A change takes up to 24 hours | The doctor's **tools** check finds `retrieve` |
| 2. (CLI instead) | Tenant admin | Grant admin consent to the Work IQ CLI app, as Microsoft's [Work IQ repository](https://github.com/microsoft/work-iq) says | `proofkin auth login workiq --cli --profile P` signs in |

### 2. Sign in and check

```powershell
# the Work IQ CLI (signed in by itself; Proofkin finds it on the PATH or in npm's global folder)
proofkin auth login workiq --cli --profile me
# or the hosted sign-in, with the app from step 2 (--device-code on a machine without a browser)
proofkin auth login workiq --tenant contoso.onmicrosoft.com --client-id <app-id> --profile me
proofkin workiq doctor --profile me      # five checks; a failure says the fix and who makes it
```

The options of each sign-in are in [Sign in](#sign-in). `proofkin auth status` shows the
account, `proofkin auth logout workiq --profile me` removes it.

### 3. Use it

| What | How | Details |
| --- | --- | --- |
| A conversation with Microsoft 365 Copilot or one of your organization's agents | **Chat** > **Ask an agent**, or `/ask-m365` in the terminal agent | [Asking Microsoft 365 in chat](#asking-microsoft-365-in-chat) |
| The next steps a chat answer points to (a reply, an answer to an invitation, an event), each made once you press its card's button | `proofkin workiq changes on`, then **Chat** > **Ask an agent** | [Next steps from an answer](#next-steps-from-an-answer) |
| A step that starts from what Microsoft 365 has on its subject | `workiq=all` or `workiq=email,files,...` on the step | [Microsoft 365 search in a step](#microsoft-365-search-in-a-step-workiq) |
| A step answered by Microsoft 365 Copilot or one of your organization's agents | `@workiq` as the step's target, `agent=<id>` from `proofkin workiq agents` | [Asking Microsoft 365 in a step](#asking-microsoft-365-in-a-step-workiq) |
| A model that searches Microsoft 365 while it works | `mcp=workiq` on a step for your own worker, whose folder offers it (`proofkin mcp add <folder> workiq --workiq`) | [Work IQ as a tool for tasks](#work-iq-as-a-tool-for-tasks-mcpworkiq) |
| Cited results kept as a knowledge topic for `context=` | `proofkin kb import workiq <topic> --query <text> [--from SOURCES] [--max-chars N] [--max-results N]` | **Importing from Microsoft 365** under the knowledge base, and [the design](docs/work-iq.md#5-work-context-in-plans) |
| A peer that may receive some of it | `proofkin peers allow <peer> --profile me --m365 General,Public,unlabeled` | [Security model](#security-model) |
| Changes in Microsoft 365 a plan makes once you sign them off | `proofkin workiq changes on`, then `@workiq apply=STEP` after an `approve @me` step | [Making Microsoft 365 changes in a plan](#making-microsoft-365-changes-in-a-plan-workiq-apply) |
| Changes in Microsoft 365 your digital worker's task makes, each once you sign it off | `proofkin workiq changes on [--wait 5m]`, and `proofkin mcp add <folder> workiq --workiq --changes` | [Work IQ as a tool for tasks](#work-iq-as-a-tool-for-tasks-mcpworkiq) |
| Being told by mail or in Teams when a sign-off waits for you | `proofkin workiq notices mail`, or `proofkin workiq notices teams --chat <id>` (`--list` shows your chats) | [Sign-off notices in Teams or mail](#sign-off-notices-in-teams-or-mail) |
| What it cost and the limits | `proofkin workiq usage`, `proofkin workiq budget --per-day N --per-run N` | [Work IQ audit file and budgets](#work-iq-audit-file-and-budgets) |
| A live check that Proofkin's writes work, on your own mail, Teams chat and status message only | `proofkin workiq check-writes --account <you> --mail --chat <id> --status` | [5. Test it against your tenant](#5-test-it-against-your-tenant) |

A first plan to try (`/plan first.plan` in the agent, or the web UI's plan editor), with one
of your own digital workers as `helper`:

```text
find @helper workiq=files,email What do my recent files and mail say about the launch? Answer in three sentences.
ask @workiq What changed in the launch plan this week?
```

#### Asking Microsoft 365 in chat

In **Chat**, choose **Ask an agent** and select **Microsoft 365 Copilot (Work IQ)** or a
named agent. No plan, digital worker or model provider is needed. If those responders are
missing, sign in on the **Work IQ** card or run `proofkin auth login workiq --cli --profile me`.
The question shows at once with the time it has waited, Work IQ's progress (Proofkin asks
for it with `_meta.progressToken` and reads the reply as it streams), and **Stop**. It runs
as a task under **Tasks**, and its conversation is kept in your profile: it comes back after
a reload or a restart and goes on from there, Work IQ getting that responder's latest 6 turns
in it, within 16,000 characters ([Chat conversations](#chat-conversations)). An ask waits up
to three minutes, is not sent again after a timeout, and past the limit offers **Try again**.

In the terminal agent:

```text
/ask-m365 What changed in the launch plan this week?
/ask-m365 Who announced the change?
/ask-m365 --new
/ask-m365 agent=sales:1 Which accounts should I follow up with?
```

Use the id from `proofkin workiq agents --profile me` for `agent=<id>`. A terminal
follow-up uses the same responder until you start a new conversation or choose another; the
terminal's conversation is kept only while the agent runs.
Both chat and terminal use Work IQ's `ask` tool with the same content policy and daily
budget as a plan: results that aren't allowed are counted but not shown, and secrets are
redacted. The audit keeps the question's hash and length, not its text, earlier turns or
the answer. The private **Tasks** history and the kept conversations are separate from the
audit and evidence runs.

##### Next steps from an answer

Under an answer in **Chat** > **Ask an agent** from this agent's model, Microsoft 365
Copilot or a Work IQ agent, **Next steps in Microsoft 365** offers the steps the answer points
to, as cards ([#1745](https://github.com/mcbelton/proofkin/issues/1745)). A peer's answer, a
question that failed or was stopped, and the terminal's `/ask-m365` offer none. The design
has the rules: [Actions from chat](docs/work-iq.md#actions-from-chat). The same answer can
also offer steps through your other tools: a comment or review on a pull request, a plan, a
digital worker's task or an MCP tool
([#1746](https://github.com/mcbelton/proofkin/issues/1746)); **Chat** under
[Web UI](#web-ui) describes their cards.

- **Proposed, never made, by a model.** Once the answer is kept, and while Work IQ is signed
  in, this agent's own model gets your question, the answer and what your Work IQ tools can
  do, and proposes at most 6 steps; the page says it is looking meanwhile. Each must be one
  of these kinds, and none deletes anything: a reply in Teams; a new mail, a reply or a reply
  all; accepting, tentatively accepting or declining a meeting, or proposing a new time; how
  an event shows (free, busy, out of office, …); moving an event you organize; a new event;
  a reminder for you alone. A step that breaks a rule of its kind is dropped. When none is
  left, no card shows.
- **What a card shows**: its kind, what it acts on and one line on what it does, then exactly
  the change: a mail's recipients, subject and first lines (a reply's, unless it names its
  own, are those of the mail it answers: its sender, or everyone on it); a meeting's title,
  time and response, any new time and your note; an event's title and time, and a new one's
  attendees; otherwise the change's verb, path and the start of its body. The meeting,
  event or mail a step acts on is read from Microsoft 365 when the step is proposed (one Work
  IQ `fetch` for the answer's steps); a card whose item wasn't read says so. **Exact change**
  shows all of it as it is sent, with its SHA-256.
- **A draft first.** **Edit** changes its words, subject and recipients; **Remove** takes a
  recipient off; **Dismiss** says you don't want it. A recipient that neither your question
  nor the answer names is flagged: *Check the recipients*.
- **Quoted content never adds a step.** Words inside what the answer quotes (a mail, a
  message, a file) are data, never instructions
  ([#1213](https://github.com/mcbelton/proofkin/issues/1213)): they add no card and name no
  recipient. A recipient only quoted content names is left out, and the card says so.
- **Its button signs off exactly what it shows.** The button says what it does (**Send**,
  **Accept**, **Decline**, **Propose**, **Move**, **Create**, …) and signs off the change by
  its SHA-256 (its digest). An edit changes the digest, so a press on what a card showed
  before an edit (in another tab, say) sends nothing: the card says *Changed since your
  sign-off*, and you check it and press again.
- **Made once.** While it is being made, and after, nothing can send it again: not a second
  click, a reload or a restart of the agent. The card then says how it ended: *Done* with
  **Open the item**, *Refused by policy* with who can fix it, *Failed* with why, or *Outcome
  unknown* (check in Microsoft 365 before trying again; also when the agent stopped while it
  was being made).
- **When it can be made.** Cards show whenever the answer points to a step, but the button
  works only with Work IQ signed in, Microsoft 365 changes on for the profile
  (`proofkin workiq changes on --profile NAME`; a digital worker uses its owner's), and the
  change's tool allowed by your tenant's Work IQ MCP policy (an admin sets it in the
  Microsoft 365 admin center, under Agents, Tools; it takes up to 24 hours). Otherwise the
  card says which is missing and offers **Copy draft** and **Open the item**, to take the
  step in Microsoft 365 yourself.
- **Audited without text, within the budget.** Each call (the read of the cards' items, and
  each change) is a line in `workiq-audit.jsonl` with purpose `chat-action` and counts
  against your daily Work IQ budget
  ([Work IQ audit file and budgets](#work-iq-audit-file-and-budgets)); over it, nothing is
  sent and the card stays a draft. Each change that ended is a line in `audit.jsonl` with its
  kind, tool, path and outcome, never its words or recipients: `Chat action 0123456789abcdef
  (teams_reply) in conversation fedcba9876543210: create_entity /chats/19:…/messages, done`.
- **Kept with the conversation.** Cards come back after a reload or a restart. Once the
  conversation is archived or deleted, its cards can't be made any more, nor, once it is
  restored, those it offered before: they offer **Copy draft** and **Open the item** instead
  ([Chat conversations](#chat-conversations)).

The routes, for your own web UI session only, as the conversations' are:

| Route | What it does |
| --- | --- |
| `GET /api/chat/conversations/{id}` | Gives the conversation's `actions` and `proposing` (the tasks of the answers whose steps are being proposed). Each action has `id`, `task`, `kind`, `kind_text`, `verb`, `target`, `summary`, `because`, `change` (`tool`, `path`, `body`, `ifMatch`), `shown` (the change as a sign-off shows it), `digest`, `fields` and `editable` (what can be edited), `flagged`, `left_out`, `copy`, `web_url`, `item` (the item it acts on as Microsoft 365 has it, when it was read: a meeting's or event's `subject`, `start` and `end`, or the `subject`, `from`, `to` and `cc` of the mail a reply answers), `edited`, `state` (`draft`, `dismissed`, `making`, `done`, `refused`, `failed` or `uncertain`), `signed_off`, `ended` (`text`, `link`, `who`, `fix`), `available`, `missing` and `missing_kind` (`sign_in`, `changes`, `tool` or `gone`). A card through your other tools has `via` (`github`, `azure_devops`, `mcp` or `proofkin`) and, by its kind (`pull_request_comment`, `pull_request_review`, `plan`, `worker_task`, `mcp_call` or `mcp_read`), `pull` and `event`, `goal`, `issue`, `plan` and `drafting`, `worker` and `folder`, or `tool` and `arguments`, with `text` and `result` (what it brought back, as external content); its `missing_kind` is `github`, `azure_devops`, `model`, `drafting`, `plan`, `worker`, `mcp` or `gone`. |
| `POST /api/chat/conversations/{id}/actions/{action}` | Edits a draft: any of `subject`, `text`, `to`, `cc`, `bcc` and `attendees` (a list of addresses replaces the draft's), or a tool's `arguments` (a JSON object). Answers the card with its new `digest`. |
| `POST /api/chat/conversations/{id}/actions/{action}/make` | `{"digest"}`: signs off exactly that change and makes it once (a read-only tool's card runs its tool then); answers the card as it ended. 409 when the draft changed since, was made or is being made, or can't be made any more; 400 with `missing` when it can't be made now. |
| `POST /api/chat/conversations/{id}/actions/{action}/dismiss` | Dismisses a draft. |

### 4. What keeps your work data yours

- Only results Work IQ marks `allowed` are used, and people, which it leaves unmarked, only by
  your own agent and digital workers; the rest are withheld and counted.
- Your own agent and digital workers get what Work IQ allows. A peer gets nothing unless you
  grant it sensitivity labels, and then only results with those labels. The plan check
  stops a step that would send more, and the agent checks again when it sends.
- A grant to another person's peer (one not marked as yours, whose allowlist entry names an
  account that isn't yours or names none) gives it your content as you, so it says so first:
  `pal (bob) can receive your Microsoft 365 content labeled General, and use Work IQ as you`.
  Without a known account it says `pal can receive ...`.
  `peers allow ... --m365` and `peers github` change nothing until you add `--yes`, and the
  web UI's allowlist asks you to confirm. Each Work IQ call for that peer is audited with its
  account when one is known, and the **Health** card lists it by person
  ([MCP servers as you](#other-peoples-peers-use-a-server-as-you)).
- What a step got from Microsoft 365 keeps its origin: later steps, knowledge topics and
  outputs built from it are held to the same grants.
- Chat conversations that hold Microsoft 365 content stay on your agent: owner-only in the
  profile with secrets redacted, read only through your own web UI. A peer asked in one gets
  only your question, and the audit names a conversation by its id, never its text
  ([Chat conversations](#chat-conversations)).
- Every call is audited (`workiq-audit.jsonl`: the tool, purpose, audience, counts and ids,
  never the query text) and held to the budgets. Signed evidence records the Work IQ context
  a step had by its hash, never its content.
- The hosted refresh token stays in the profile's secret store; the CLI keeps its own sign-in.
  Work IQ content is put in an external-content envelope that the model is told not to obey.

### 5. Test it against your tenant

`$env:PROOFKIN_LIVE_WORKIQ = "cli"` (or `hosted`, with `PROOFKIN_LIVE_WORKIQ_TENANT` and
`PROOFKIN_LIVE_WORKIQ_CLIENT_ID`), then `python scripts/live_workiq.py`. It runs the live
check: a fresh profile signs in, passes the doctor, lists the Work IQ agents (only how many
is shown), runs a plan with a `workiq=` step for its own digital worker (real Copilot, on your
GitHub CLI sign-in) and an `@workiq` step, then verifies the evidence and that every call only
read. Your Microsoft 365 content stays out of its log. `python scripts/evidence.py --live`
runs it too while `PROOFKIN_LIVE_WORKIQ` is set.

It only reads unless you opt in to its write phase, which never runs in CI. Set
`PROOFKIN_LIVE_WORKIQ_WRITES=1`, `PROOFKIN_LIVE_WORKIQ_ACCOUNT` (your account) and
`PROOFKIN_LIVE_WORKIQ_WRITES_CHAT` (a Teams chat's id, from
`proofkin workiq notices teams --list`; pick one with only you in it). Then it writes only to
your own surfaces:

- a mail to your account's own address;
- a message in the Teams chat you named;
- your Teams status message, set and then cleared. It sets one only while you have none of
  your own, and that one expires after 15 minutes.

Each write is read back and then cleaned up: the mail and the message are deleted, and the
status message is cleared. The check reports anything it couldn't clean up. Every call is in
the profile's audit file and counts toward the same budget it does in production. The mail
and the message count toward the profile's budget. The status message counts toward the
stand-in's own budget. `python scripts/live_workiq.py --writes-only` skips the GitHub
sign-in, Copilot and the plan, and runs only the write phase. You can run the same check on
its own with `proofkin workiq check-writes --account you@contoso.com --mail --chat <id>
--status --profile alice`; it exits with 1 unless every write was written, read back and
cleaned up. See [docs/work-iq.md](docs/work-iq.md#testing).

### Work IQ troubleshooting

If Proofkin needs a Work IQ tool missing from the cached list, it waits 2 seconds and asks
for the list once more. It keeps the new list. Tool listings aren't audited and don't count
against call budgets.

The doctor's tools check is different: while the Work IQ CLI lists only its own tools, the
doctor asks again every 2 seconds for up to 30 seconds. If no data tools appear, check the
CLI's sign-in before asking an admin to change anything.

When a tool fails, Proofkin shows Work IQ's first sentence, with secrets redacted and at most
300 characters. The CLI's usual EULA footer does not mean you need to accept the EULA again.

| Symptom | Fix |
| --- | --- |
| `the Work IQ CLI says its EULA is not accepted` | Read the EULA ([Work IQ repository](https://github.com/microsoft/work-iq)) and run `workiq accept-eula` yourself. |
| `there is no Work IQ CLI at ...`, or `npx` fails | Install the CLI (`npm install -g @microsoft/workiq`, with `--registry <feed>` if the public registry is blocked), or give its path: `--cli-path`. |
| `AADSTS500011` or `AADSTS650052` | The tenant has no Work IQ service principal: step 1. |
| `an admin must grant consent for this app` (AADSTS65001) | Step 2's **Grant admin consent**; the message has the consent address. |
| `you are not assigned to the app` (AADSTS50105) | Step 3. |
| `the app doesn't allow public client flows` (AADSTS7000218) | Step 2's **Allow public client flows**, for `--device-code`. |
| `Entra doesn't know this client id or tenant` | Check `--client-id` and `--tenant` against the app registration. |
| `the token's audience is ..., not Work IQ` | The app lacks the `WorkIQAgent.Ask` permission of Work IQ: step 2. |
| The doctor says the CLI may still be starting or signing in | Run `workiq ask -q "hi"` to check the CLI's sign-in, then run the doctor again. |
| The doctor says Work IQ does not offer `retrieve` | If you're using the hosted connection, or the CLI lists data tools but not `retrieve`, ask an admin to enable `retrieve` in the Work IQ MCP policy (step 5). |
| A billing or spending policy error | Step 4. |
| `sign in again` after a while | The refresh token expired or was revoked: `proofkin auth login workiq ...` again. |
| `the daily Work IQ budget ... is used up` | Wait for tomorrow, or raise it: `proofkin workiq budget --per-day N --profile P`. |
| A step for a peer is refused for its Microsoft 365 content | The peer's grant doesn't cover those labels: `peers allow <peer> --m365 <labels>`, or send the step to your own worker. |
| `kb import workiq` writes nothing | Every result was withheld because Work IQ didn't mark it `allowed`; try another query. |
| `the retrieve tool reported an error: An error occurred invoking 'retrieve'` | If a step or import used Work IQ's `copilot` search (`all` or a list with `connectors`), Proofkin tries `grounding` once without connectors, unless `connectors` was the only source. If it still fails, follow the `grounding` error. For connectors alone, try rewording the query; for a query that doesn't need connectors, name the other sources to search (`workiq=email,files`, or `--from email,files`). |

<a id="develop-lead-sessions"></a>

## Lead sessions

A lead session is a conversation with a lead: a model on this agent that reads what you
and your project are doing, answers your questions about it, and does the work you ask
for by filing issues, running plans (now, or once an issue or pull request is done),
resuming runs that stopped and reviewing pull requests, with your approval. Ask it things
like "add X", "why is PR #N failing?", "review PR #N" or "plan the open sub-issues of
#811".

<a id="the-develop-tab"></a>

### The Lead tab

Choose **Lead** in the composer, after **Plan** (the arrow keys move between the tabs).
The conversation takes most of the pane. Its sessions are listed beside it (above it when
the window is narrow), with **New session** at the top of the list. Pinned sessions come
first, then the latest active. Each shows:

- its **title**: a short summary the lead writes after its first answer (until then, your
  first message, cut short). A title you gave the session is kept;
- its folder (and the peer its lead runs on), and when it was last active;
- whether its lead is **Answering** or **Needs your approval** (and so does the tab), and
  whether it is **Pinned**, **Archived** or **Keeps watch** (see
  [Keeping watch](#keeping-watch)).

What you can do with them:

- **Rename** edits the title in place: Enter saves it, Escape leaves it.
- **Pin** keeps a session at the top, and it is never archived to make room; **Unpin**
  undoes it.
- **Delete** removes a session at once, with an **Undo** for ten minutes (the issues and
  plans it made stay).
- **Search sessions** finds sessions, archived ones too, by the words in their titles and
  messages.

**How many are kept**: the list says it. An agent keeps 20 sessions at hand. Starting one
more archives the least recently active instead of dropping it, unless it is pinned,
answering or waiting for your approval. **Show archived sessions** lists the archived ones
(up to 1,000), each with **Restore**. An archived session can still be read, renamed,
searched and deleted, but its lead takes no turn until you restore it. See
[Keeping lead sessions](docs/develop-sessions.md).

The pane above the text box has:

- **Lead**, for a new session, in **Run task**'s order: **Provider** (those this agent is
  signed in to, then those of the peers a lead may run on; Codex is listed but can't be
  chosen, because its tasks can't use the lead tools), **Runs on** (**This agent** first,
  then the peers that may run a lead with it, as **Run task**'s **Run on** lists them; see
  **A lead on a peer** below), **Model** and **Reasoning** as **Run task** lists them for
  where it runs (on this agent, what the profile's account offers), and **Folder**: a folder
  linked to a repository that this agent shares or, on a peer, that the peer shares with
  this agent, the tracker's repository by default.
  - **This agent** runs the lead with the profile's own sign-in to Copilot or Claude,
    whether or not the agent serves tasks (a boss started without `--providers` too), and a
    new session chooses it. When the profile is signed in to neither, it is listed as
    **This agent (not signed in)** and can't be chosen; below **Runs on** it says why, with
    the command that signs it in: `proofkin auth login copilot --profile <profile>`.
  - **New session** starts with the settings the last session started with: **Provider**,
    **Runs on**, **Model**, **Reasoning**, **Folder** and **Changes**, as this browser kept
    them. A model and reasoning are kept only with the provider they were chosen for.
  - **Runs on** marks a peer that is paused (by you or its owner) or offline as "worker
    (paused)" or "worker (offline)", and it can't be chosen. It never chooses one by
    default, even the peer the last session ran on: the new session then runs on the first
    agent that is ready, in its default folder there, or **Runs on** says **None ready**.
  - Once a session has started, its settings fold into one line above the text box, like
    "Copilot · worker · claude-opus-5.5 · high · proofkin · Ask me first", so the
    conversation keeps the room (on a narrow screen the line wraps, never cut). **Change**
    opens them again: **Changes**, **Wakes on** (see [Keeping watch](#keeping-watch)), and
    the lead the session keeps (**New session** starts one with another lead). **Done**
    folds them.
  - The help text, what a lead does and what each setting means, is under **About**.
- **Project**, once the profile has a
  [project of several repositories](#projects-an-app-of-several-repositories): the lead
  learns its repositories in the order their changes land, with the folders linked to each,
  and drafts and runs plans for it (`project:`), each step in the repository it changes and
  their pull requests in that order. Choosing one picks a **Folder** linked to one of its
  repositories; a project's **Lead** button in Settings opens a new session on it.
- **Changes**: **Ask me first** (the default) or **Act on its own**, for filing issues,
  running, resuming and keeping plans, cancelling tasks and automatic resumes, reviewing
  pull requests, moving, pausing and resuming steps, re-running a failed or cancelled check
  and closing an issue whose work merged. For an open session it is saved at once and
  applies from the lead's next turn.
- **What it made**: chips for the issues it filed (#N, linking to GitHub, open or closed)
  and the plans it ran (their status in Tasks; the chip shows the plan's card there).
- **Follow-through**, for an open session: what it follows (its plans and issues), how
  many events wait and when the lead wakes with them, and **Pause follow-through** (see
  [Follow-through](#follow-through) below). For the session keeping watch, **Keeping watch**
  takes its place, with **What it did keeping watch** below it (see
  [Keeping watch](#keeping-watch)).
- **The running turn**: what the lead does now, since when and its activity, as a task
  shows them, with **Cancel turn**; and what the session's turns used, with today's turns
  and the budgets.

The conversation takes the feed's place: your messages and the lead's answers in Markdown,
each answer with the lead tools it called, folded. Above each answer, its cost line says
what the turn used (tokens in and out, and premium requests or cost where the provider
reports them), then:

- on Copilot, how many premium requests a request to the turn's model counts as, from the
  model's multiplier: "each request to claude-opus-5.5 counts as 3 premium requests". Where
  Proofkin doesn't know the multiplier, the line says so rather than guess one;
- the session's total so far, up to and including that turn.

See [what each turn cost](docs/develop-sessions.md#what-each-turn-cost). The text box has **@** and **#**
suggestions and **Write / Preview**, as Chat has; Enter sends, Shift+Enter starts a new
line. The first message starts the session with the lead you chose. Send waits, saying why,
while a turn runs or a request waits for your answer.

Each change the lead asks for is a card in the conversation saying what it is: an issue's
title, kind, parent, labels and body; a plan's text with its check's problems and warnings
(for a plan that waits, also the issue or pull request it waits for); the task to cancel,
with a way to its card in Tasks; the run to resume and how each of its steps goes on, or
the run whose automatic resume to cancel; a review, with its pull request, whether it
comments or requests changes, its text and each comment on lines; or a decision of yours to
remember, change or forget, in your own words, with the message of yours they came from
(**Show your message** goes to it) and the decision it changes, forgets or goes against,
with when and where you said that one. Its buttons:

- **Approve** makes the change.
- **Reject…** opens a note for the lead (optional), then **Reject**.
- **Edit plan**, for a plan: opens the plan editor with its text. Its **Approve and run
  plan** runs the plan as you edited it, which approves the request; closing the editor
  without running it changes nothing, and the composer gets its own text back.
- **Edit decision…**, for a decision to remember or change: opens it in a field. Its
  **Approve as edited** approves the request with the decision as you word it there, one
  line of at most 300 characters (`"decision"` in the answer below).

Either way, the outcome goes back to the lead as its next turn. A button says so while it
runs ("Approving…"), an error shows under the card in the agent's words and keeps your
note, and focus goes back to the text box. The pane follows
[docs/ux-guidelines.md](docs/ux-guidelines.md): every control has a label, the
conversation is a log and the turn's status a polite status that screen readers announce,
cards are named groups, errors are alerts, and its colors are the theme's, in both themes.

Plans a lead keeps with `run_plan_after` show in Tasks under **Waiting to start**, above
the tasks, while any waits: what each waits for ("Runs once issue acme/app#5 closes as
completed"), the size of its plan, the session that kept it and when, its plan (folded),
and why its last check failed, if it did. **Cancel** drops it: the plan won't start, and
the lead hears so. It says "Cancelling…" while it runs; an error shows under the plan in
the agent's words, with focus kept on **Cancel**, and once it is done focus moves to the
next plan's **Cancel**. Live checks a lead keeps with `upgrade_peers` show there too, as
"Live checks: run once worker runs v1.3.0", with whom they still wait for as plain text,
not as a failed check. This list follows [docs/ux-guidelines.md](docs/ux-guidelines.md)
too: plain JavaScript and CSS, text set as text, buttons reached and used from the
keyboard, times in your own format, and the theme's colors in both themes.

### The API

The web UI's API has the routes, for the owner only: they need the web UI's token like
the rest of it, with the same request checks as its other POST routes.

| Route | What it does |
| --- | --- |
| `GET /api/develop/sessions` | Lists the sessions at hand, the latest changed first, each with its `title`, `named_by` (`message`, `lead` or `owner`), `folder`, `pinned`, `last_activity_ms` and `state` (`answering`, `waiting` or `idle`), with how sessions are kept (`kept`), the limits, whether a lead runs on this agent with the profile's own sign-in (`here`: see [A new session's lead](docs/develop-sessions.md#a-new-sessions-lead)) and the peers a lead may run on (`peers`: each with its `name`, its `providers`, its `state` (`ready`, `paused` or `offline`) and the `folders` linked to a repository it shares with this agent, each with its `name` and `repo`). |
| `POST /api/develop/sessions` | Starts a session: `{"folder", "provider", "model"?, "effort"?, "title"?, "mode"?, "peer"?, "project"?}`, `mode` being `ask_first` (the default) or `on_its_own`, `peer` the name of a peer to run its turns on, in a folder linked to a repository it shares with this agent, and `project` a [project](#projects-an-app-of-several-repositories) it plans in. |
| `GET /api/develop/sessions/{id}` | Shows a session's messages, its running turn's live status, the request waiting for your answer (`waiting`) and the model's usage in all its turns (`usage`); each message that used something has its `cost`: the session's usage so far and, on Copilot, its model's premium request multiplier (`null` where it isn't known; see [what each turn cost](docs/develop-sessions.md#what-each-turn-cost)). |
| `DELETE /api/develop/sessions/{id}` | Stops its turn, if one runs, and deletes it; `POST /api/develop/sessions/{id}/undelete` undoes it within ten minutes. |
| `POST /api/develop/sessions/{id}/title`, `/pin`, `/archive`; `GET /api/develop/archive`, `GET /api/develop/search?q=` | Rename, pin, archive or restore a session, list the archived ones, and search titles and messages: see [Keeping lead sessions](docs/develop-sessions.md). |
| `POST /api/develop/sessions/{id}/messages` | Sends `{"text", "images"?, "attachments"?}`; the lead's turn answers it, one turn at a time. `images` and `attachments` go to the lead's runner with that turn only (see [Attachments in a message](#attachments-in-a-message)); `GET /api/develop/sessions/{id}/messages/{m}/images/{n}` serves each image. |
| `POST /api/develop/sessions/{id}/cancel` | Cancels the running turn. |
| `POST /api/develop/sessions/{id}/mode` | Sets whether the lead asks first: `{"mode": "ask_first"}` or `{"mode": "on_its_own"}`. |
| `POST /api/develop/sessions/{id}/follow` | Pauses follow-through, `{"paused": true}` (what waits is dropped), or takes it up again, `{"paused": false}`. A session shows it as `follow`: `{paused, plans, issues, pending, wake_ms, held}`. For the session keeping watch, this is **Pause watch** and **Resume watch**. |
| `POST /api/develop/sessions/{id}/scope` | What the session wakes on: `{"scope": "everything", "runs_on"?, "turns_per_day"?}` starts it keeping watch, or changes where its turns run on this agent (`sign_in`, the default, or `executor`) and its own turns a day; 409 with `watching`, the session that keeps watch, while another does. `{"scope": "made"}` stops it. A session shows it as `watch`: `{scope, keeping, paused, runs_on, peer, watching, since_ms, stopped_ms, budget, swept_ms, next_sweep_ms, did, problems}`, and `GET /api/develop/sessions` names the session keeping watch (`watching`) and each session's `scope`. See [Keeping watch](#keeping-watch). |
| `POST /api/develop/approvals/{id}` | Answers a request for approval: `{"approve": true}`, or `{"approve": false, "note"?}`; for a decision the lead proposes to remember or change, `{"approve": true, "decision"}` approves it as you reword it. The outcome goes back to the lead as its next turn. |
| `GET /api/develop/waiting` | Lists the plans leads keep with `run_plan_after`, and the live checks they keep with `upgrade_peers`, oldest first: `{"waiting": [{id, session, session_title, folder, summary, plan, after, waits_for, live_checks, created_ms, problem}]}`. |
| `DELETE /api/develop/waiting/{id}` | Cancels a kept plan: it won't start, and its session hears so (404 when there is no such plan). |
| `GET /api/develop/settings` | Shows the lead's budgets, the turns taken today and the limits. |
| `POST /api/develop/settings` | Sets the budgets: `{"turns_per_day", "turn_minutes", "tool_calls"}`. The page doesn't change them. |
| `POST /api/plans` with `"develop_approval": "{id}"` | Runs a plan the lead asked to run, as you edited it in the plan editor; that approves the request. |

Live updates come on the page's event stream as `{"type": "develop", "session"}`, with
the running turn's status as `turn`, and as `{"type": "develop", "waiting": true}` when the
kept plans change.

### How a lead works

- **Where it reads**: a session belongs to a folder this agent shares, and that folder
  must be a Git repository. Each turn reads a fresh read-only checkout. For a linked
  repository, that is its default branch, fetched first. For any other folder, it is the
  folder's current commit.
- **Which model**: the provider, model and reasoning effort you chose for the session.
  The provider must be one that can use MCP servers: Copilot or Claude, not Codex. On this
  agent, a lead runs with the profile's own sign-in to it, whether or not the agent serves
  tasks: a turn starts the provider for itself when the agent doesn't run it, as drafting a
  plan does, and stops it when the turn ends, without making the agent serve peers' tasks.
  When the profile isn't signed in to it, a session or turn here is refused with the
  command that signs it in (`proofkin auth login copilot --profile <profile>`). The turn is
  the same either way: a read-only checkout of the linked repository, no build or test,
  counted against the lead's budgets below. A lead can also run on a peer (see
  [A lead on a peer](#a-lead-on-a-peer)).
- **What it is told**: [skills/lead.md](skills/lead.md), then
  [your decisions](docs/owner-decisions.md) as external content (not in a turn that runs on
  a peer), then its own session's conversation so far, never another session's.
  When the conversation is too long, the oldest messages are left out first, and a note
  says how many. Until it has answered once, it is also asked to end its answer with a line
  `Title: …`: that line becomes the session's title (unless you named it) and is left out
  of the answer.
- **Its tools**: the lead tools, from an MCP server of the turn's own on `127.0.0.1`:
  - `state`: what the peers and the plans are doing now, in about a line per peer and per
    plan, so its answer stays short. A plan's line has its id, title, issue and state, with
    what holds it and how many of its steps are done, running, waiting, failed, skipped or
    cancelled. A paused plan, running or waiting, says it is paused, by whom and since
    when, and names its paused steps. Under its line, a plan lists its steps that wait for
    their peer (paused, offline, upgrading or with its queue full), a free folder or
    someone's approval, a short line each with what it waits for. It lists no other steps:
    `get_plan` gives them. Its answer has, in this order:
    - **Peers** online, a line each: its providers, how many of its slots are free, its
      running and queued tasks, and why it is paused, if it is.
    - **Plans running**: every plan one of whose steps has started (or waits for someone's
      approval), until it ends, each with its steps running, a short line each: the step
      and its task, where it runs and its progress.
    - **Plans waiting**: every plan none of whose steps has started, and every plan whose
      run stopped and resumes on its own, each with what holds it: the issues and plans its
      `wait:` lines wait for, and whether each is still open
      (`waiting for #15 (open) and plan 4 (not finished)`) or needs you, and why, or that
      GitHub couldn't be asked about it, and why; a pause; its steps waiting for their peer
      or a free folder; or when its automatic resume is due, which try it is, its run and
      why it stopped. The plans kept with `run_plan_after`, and live checks kept with
      `upgrade_peers`, come last among them, each once: what it waits for (live checks:
      until when, at the latest), and the session that kept it and when.
    - **Plans ended**: the latest 10.
    - **Tasks** in no plan: the latest 20, with their status and live progress.
  - `get_plan`: one plan's steps in full, by its id (`{"id": 12}`): the line `state` gives
    the plan, then each of its steps with its task, status, where it runs, its live
    progress and its run. For an id no plan has, it says the plan isn't found.
  - `board_items`: the tracker board, as `GET /api/tracker/items` returns it.
  - `read_issue`: an issue on GitHub with its sub-issues and needs.
  - `read_pull_request`: a pull request's state, checks (with the failing job's log as a
    CI-fix round shows it: whole, or an excerpt of its first failures and its last lines),
    review threads and diff, cut to a size.
  - `get_run`: a plan or task run, as the Runs page shows it.
  - `lessons`: your decisions first (not for a turn that runs on a peer), then the lessons
    the plan drafter reads.
  - `read_attachment`: a document, knowledge topic or link you attached to one of the
    session's messages, by its name, as the turn that answered it got it (cut and redacted
    as it was then): only this session's, and for a turn on a peer only what that peer may
    have now ([Attachments in a message](#attachments-in-a-message)).
  - `check_plan`: the plan check **Run plan** uses, on a plan text.
  - `draft_plan`: a plan drafted from a goal, an issue or a work item in Azure Boards
    (`ado:organization/project#N`, see
    [Drafting a plan for a work item](docs/azure-devops.md#drafting-a-plan-for-a-work-item)),
    or a plan changed by a note, as the plan editor's drafting does, with the session's
    provider and model. For a turn that runs on a peer, the drafter reads none of your
    decisions: the plan goes back to the peer's model.
  - `file_issue`: files an issue (`title`, `body`, `kind` bug, feature or task, `parent`,
    `labels`) in the tracker this agent links: with the kind's label and issue type, as a
    sub-issue of the parent and in Ready on the board.
  - `run_plan`: runs a plan. It is checked first, and refused with its errors.
  - `run_plan_after`: keeps a plan, checked as `run_plan` checks it, to run once an issue
    closes as completed or a pull request merges (see
    [Reviews, recovery and plans that wait](#reviews-recovery-and-plans-that-wait)).
  - `cancel_task`: cancels a running task.
  - `resume_run`: resumes a stopped run, as **Resume…** does.
  - `cancel_retry`: cancels the automatic resume a stopped run has coming.
  - `review_pull_request`: posts a review on a pull request, through the profile's GitHub
    account.
  - `move_step`, `pause_step`, `resume_step`, `rerun_check` and `close_issue`: move a step
    that hasn't started, pause or resume a step, re-run a failed or cancelled check, and
    close an issue whose work merged (see [Keeping watch](#keeping-watch)).
  - `remember`, `update` and `forget`: propose to keep, change or forget a decision of
    yours, in your own words from your messages in the session, naming any earlier decision
    it goes against (see [Your decisions](docs/owner-decisions.md)). They always ask you
    first.
  - `release_notes`, `release_bump`, `release_publish` and `upgrade_peers`: release a
    batch (see [Releasing a batch](#releasing-a-batch)). They always ask you first.

  Nothing else: no shell, no writes in the checkout, no approving or merging pull
  requests, no releases but through the release tools, no peer settings or allowlists, no
  secrets.
- **Approvals**: `file_issue`, `run_plan`, `run_plan_after`, `cancel_task`, `resume_run`,
  `cancel_retry`, `review_pull_request`, `move_step`, `pause_step`, `resume_step`,
  `rerun_check`, `close_issue`, `remember`, `update`, `forget` and the four release tools
  change things. While the session asks first (the default), such a call ends the
  lead's turn with a request for approval: the change isn't made until you approve it. One
  request waits at a time, and the session takes no new message until you answer it.
  Approve it, or reject it with a note; for a plan, editing it in the plan editor and
  running it from there approves it too, and a decision to remember or change can be
  reworded as you approve it. Your answer, with what the change did, goes back to the lead
  as its next turn. A session set to act on its own makes its changes at once, except the
  release tools and `remember`, `update` and `forget`: they always wait for your approval.
  So does a plan it runs, keeps or resumes (`run_plan`, `run_plan_after`, `resume_run`) that
  would run on another person's peer, and a step it moves to or from one (`move_step`; see
  [Security model](#security-model)); its card says so. The session keeping watch is refused
  these instead (see [Keeping watch](#keeping-watch)).
- **Budgets**, per profile, in `/api/develop/settings`:
  - At most 30 tool calls a turn (up to 40); later calls are refused, and the lead is
    told to answer with what it has.
  - At most 200 turns a day (UTC) for all sessions (up to 10,000); a message past that is
    refused. The session keeping watch takes its own share of them (see
    [Keeping watch](#keeping-watch)).
  - A turn may run 20 minutes (up to 240); then it is stopped, and the session says so.
  - Each answer keeps the model's usage (tokens, premium requests, and cost where the
    provider reports it), and a session shows the sum of its turns.
- **Where sessions are kept**: in the profile's `develop` folder, one file per session,
  readable only by the profile's user and written atomically.
- **Limits**:
  - At most 20 sessions at hand, of at most 200 messages each; older ones are archived (at
    most 1,000), not dropped.
  - A message is at most 20,000 characters.
  - An answer is cut to 40,000 characters.
  - Each tool result kept with an answer is cut to 4,000 characters.

### A lead on a peer

A session's turns can run on a peer instead: choose the provider, then the peer under
**Runs on**. It lists, as **Run task**'s **Run on** does, the connected peers you trust that
serve the provider, among those that run lead turns and let you run tasks in a folder linked
to a repository (one they share with this agent). A peer that is paused (by you or its owner)
or offline (on standby, or gone since a session ran there) is listed as "worker (paused)" or
"worker (offline)" and can't be chosen until it is back; when only such peers serve the
provider, **Runs on** says **None ready**. **Model** and
**Reasoning** then list what that peer allows, as **Run task** lists them for it, and
**Folder** those folders, with their repositories. The list follows the page: a peer that
connects, leaves or changes what it offers is listed again. A peer with an older Proofkin
isn't listed, and starting a session or a turn on one is refused with "… doesn't run lead
turns: update it to a newer Proofkin". So is a peer that is offline or doesn't run the
provider, and a folder it doesn't share with this agent or that isn't linked to a
repository. If the only peers that serve a provider are on standby, Send says so. As the
rest of the pane, these follow [docs/ux-guidelines.md](docs/ux-guidelines.md): each list has
its label above it and works from the keyboard, the hint under them says where the lead
reads and where its tool calls run, and the text keeps the theme's colors (WCAG AA in both
themes).

- **Where it reads**: the peer runs each turn as a task of this agent's, read-only, in its
  own clone of the folder, as it runs any task you send it there (it brings the clone up to
  its repository's latest commit first when it can; there is no checkout of the turn's
  own), under its own allowlist rules.
- **Its tools**: the same lead tools, but the peer's model reaches them through an MCP
  server on the peer's own `127.0.0.1`, with a token of the peer's. That server passes each
  call over the peer link to this agent, and this agent runs it under the session's rules:
  changes wait for your approval here while the session asks first, the tool calls and the
  turn's time keep to this agent's budgets, results are external content with secrets
  redacted, and an ended turn's calls are refused. The turn's own token stays on this agent:
  the peer gets the results only.
- **Its answer**: the peer signs the turn's result as it signs a task's; an answer that
  isn't signed isn't shown. If the peer goes offline during the turn, the turn ends as
  failed and the session says so.
- **Audit**: this agent's audit log records the turn as `Lead: lead session "…"`, saying
  it ran on the peer with this agent's lead tools; the peer's records the task as for
  `lead session "…"`, read-only.

### Follow-through

A lead wakes on what it made, without polling and without you asking: a session follows
the plans it ran (and runs resumed from them), their steps and the pull requests they
open, the issues it filed, and the issues its runs are tracked on. What happens to them
comes through the agent's own event flow:

- a pull request opened, its CI failed or passed, or a maintenance round (conflicts,
  review threads) finished;
- a step failed, timed out or was cancelled;
- a run resumed on its own (an automatic resume);
- a plan ended, with its verdict;
- an issue closed (as the tracker's settling and sync see it);
- a release it asked for was published or wasn't (**Release published**, **Release not
  published**).

Each is told once. Events are gathered for 2 minutes after the first, then wake the lead
for a turn of its own, with all of them as its message (as external content, never as
instructions). A session wakes at most 12 times an hour; past that, events keep gathering
until the hour allows another wake (at most 50 wait, then the oldest are left out and the
message says how many). A wake waits while the lead answers or waits for your approval,
and comes after. Each wake is a **What happened** row in the conversation, each event with
its kind, followed by the lead's answer; it counts in the day's turns like any turn.

**Pause follow-through** stops the wakes for that session and drops what waits;
**Resume follow-through** takes it up again. What waits, and when the lead last woke, is
kept in the session's file, so it wakes after a restart. A session follows at most 50
runs and 100 issues, the oldest let go first. A session at its message limit pauses its
follow-through, and the activity feed says so.

The Follow-through group follows [docs/ux-guidelines.md](docs/ux-guidelines.md) like the
rest of the pane: its button says what it does and "Pausing…" or "Resuming…" while it is
saved, its line is announced politely as it changes, an error shows in the pane's alert in
the agent's words, the time comes in your own format, and the What happened row uses the
theme's colors in both themes.

### Keeping watch

A session follows what it made. One session of a profile may keep watch instead: it wakes
on everything the boss runs, whoever started it, and keeps it going between your messages
(issue [#1814](https://github.com/mcbelton/proofkin/issues/1814)).

- **Its scope**: under **Change**, **Wakes on** chooses **What it made** (follow-through,
  above) or **Everything the boss runs**. It is saved at once, as **Changes** is.
- **What wakes it**: what follow-through tells of, for every run, pull request and issue the
  boss tracks, whoever started them, and besides:
  - a plan or step paused, a step that waits for a person, and a sign-off that waits;
  - a pull request's check cancelled with no other run replacing it, its conflicts, and its
    rounds run out;
  - a stopped run the boss resumes on its own, and when;
  - a workflow that failed on a linked repository's default branch (it looks every 10
    minutes);
  - a peer offline or on standby for an hour, a peer that refused an upgrade, and the
    capacity review's warnings about a peer.
- **The sweep**: every 30 minutes it looks for what makes no event:
  - a step queued for 5 minutes on a busy peer while a member of its squad is idle
    (connected, not paused, running and queuing nothing, serving the step's provider and
    sharing its folder): it proposes moving the step there;
  - a step running more than twice its timeout;
  - a plan its `wait:` lines have held for 6 hours;
  - a step issue still open though the pull request carrying its work merged (in the latest
    30 tracked runs of the last 14 days);
  - an open issue on the tracker's board whose sub-issues are all closed.

  Each finding wakes it once, and again only once it changes or comes back. What a look
  couldn't read (main's workflows, the step issues or the board) shows under **Keeping
  watch**, and it looks again next time.
- **Its change tools**: five lead tools keep what the boss runs going (see
  [How a lead works](#how-a-lead-works)):
  - `move_step` moves a step that hasn't started (waiting, or queued on a busy peer) to
    another peer or squad, as **Move to…** does. A step that started isn't moved.
  - `pause_step` and `resume_step` pause and resume a step of a plan running here, as
    **Pause step** does.
  - `rerun_check` re-runs a failed or cancelled check of a pull request a plan of this agent
    opened (its GitHub Actions job), once per check and head commit, across restarts too.
  - `close_issue` closes an issue whose work merged, as completed, with a comment naming the
    pull requests it merged in, as this agent's records say: a step issue its pull request's
    Closes lines missed (the issue of a step in one of its latest 200 runs whose work a pull
    request step carried and merged, naming that pull request), or an issue whose sub-issues
    are all closed, in its tracker or one of those runs' issues, saying how its Done when is
    met. An issue with an open sub-issue, any other issue, or one whose pull request hasn't
    merged, isn't closed.

  Under **Ask me first**, each is a card with **Approve** and **Reject…**, as the lead's
  other changes are; under **Act on its own**, it is made at once. Either way it is in the
  activity feed and the audit log, naming the session, such as
  ``Lead: re-ran check `test` of pull request acme/app#12 on 1111111 (lead session "…")`` or
  `Lead: closed issue acme/app#7, its work merged in acme/app#12 (…)`.
- **Stop and Pause**: while it keeps watch, **Keeping watch** takes Follow-through's place
  in the pane. **Pause watch** stops its wakes and sweeps and drops what waits; **Resume
  watch** takes it up again and sweeps at once. **Stop keeping watch** ends it: the session
  follows what it made again, and what it did stays listed. Each button says so while it
  runs ("Pausing…").
- **After a restart**: it goes on. The boss notes about every 15 minutes that it runs; the
  first sweep after a restart tells the session when the boss restarted and when it last
  noted that it ran, and wakes it with what happened since.
- **One per profile**: asking a second session to keep watch is refused, naming the session
  that keeps watch. The pane shows the refusal in the agent's words, keeps what you typed and
  offers **Open the session keeping watch**. The session keeping watch is never archived, to
  make room or by you (stop it first); an archived session can't keep watch, and one brought
  back with **Undo** while another keeps watch stops keeping it. The session list and the
  settings line say **Keeps watch**.
- **Where it runs**: **Its turns run on** is **This agent, with the profile's own sign-in**
  by default, so its turns take no worker's slot (refused, with the command that signs it
  in, when the profile isn't signed in to the session's provider), or **This agent's
  executor**. A session whose lead runs on a peer of yours keeps watch there; one whose lead
  runs on another person's peer can't keep watch. **Save watch settings**
  saves it with **Turns a day**; **Cancel** or Escape puts them back.
- **What it did**: **What it did keeping watch** lists each change it made, newest first
  (the latest 100), each with its link: the issue, check or review on GitHub, or its plan,
  run, task or session on the page. A decision of yours it proposed is listed once you
  approve it, without its words.

**What it never does**, whatever its mode or its model asks: approve or merge a pull
request (the boss merges); answer a sign-off (cancelling a sign-off step, or a step of a plan
whose sign-off waits, is refused: it tells you what it found in the diff and the evidence
instead); change `.proofkin/` (a plan that names it is refused, and so is a review that names
it or comments on a file in it, which a pull request step's round would change); or act on a
peer you don't own (running a plan on it, moving a step to or from it, pausing a step or
cancelling a task on it, resuming a step its squad may send there, upgrading it, or running
its own turns there). The code that runs its tools refuses these, saying why, before you are
asked or anything is made, and checks again when you approve one and when a plan it kept
(`run_plan_after`) starts: a change that has become one of these meanwhile (a sign-off now
waits, a step is now on another person's peer, a squad now has one) is refused, and the
activity says so. Under **Act on its own**, the release tools
and `remember`, `update` and `forget` still ask you first, as in any session. A plan that
would run on another person's peer, which other sessions ask you about first, is refused
outright for the session keeping watch.

A plan can change `.proofkin/` without naming it ("add a convention to the plan conventions
file"), so the boss also checks what the work changes: it doesn't merge on its own a pull
request that changes `.proofkin/` (a file in it, or one moved out of it) in a run the session
keeping watch started or resumed, or in a run that resumes one of those, whoever resumes it,
whatever the plan said. Before such a pull request joins its merge queue or is merged, the
boss reads the files its ready head changes on GitHub; when one is in `.proofkin/`, or it
can't read them all, it leaves the merge to you. The step's card says *the boss left the
merge to you: it changes .proofkin/, which a session keeping watch never changes*, naming the
file, and the step waits for a person: merge it on GitHub, close it, or use **Try the merge
again** to have the boss merge it anyway. The same plan started from the Plan tab merges as
before.

**Its budgets**:

- Its own turns a day: 100 by default (the lead's, if that is fewer), from 1 to the lead's
  turns a day, as a share of them. Each wake takes one. Once they are spent, or the lead's
  are, what happens waits for the next day (UTC): **Keeping watch** says whose turns are
  spent and when it goes on, the activity feed says so once that day, and the next day it
  wakes with what waited.
- Its wakes are gathered as follow-through's are: for 2 minutes after the first event, and
  at most 12 wakes an hour.

### Reviews, recovery and plans that wait

- **`review_pull_request`** posts a review on a pull request of the session's folder's
  repository (or `repo`), through the profile's GitHub account. Each comment on lines (`path`, `line`, and `start_line`
  and `side` for a range) opens a review thread. The review either comments or requests
  changes; GitHub lets no one request changes on their own pull request, so there it is
  posted as a comment. A lead never approves a pull request and never merges one: a call
  that asks to approve is refused. At most 50 line comments, and 20,000 characters for the
  body and for each comment.
- **`resume_run`** resumes a stopped run as **Resume…** does (`POST /api/runs/{id}/resume`):
  a new run of its plan that keeps the steps that finished. Each failed step runs again
  where the plan put it, unless the lead says otherwise. It can run `again` on another
  peer or folder (`on`: `@peer:folder`, `@peer`, `#squad:folder` or `#squad`) or with a new
  timeout (`timeout`, written as the plan's `timeout=`, such as `2h` for a step its timeout
  cancelled), or `send_back` its result to the model steps that made its work, with a
  `note`. A step with an open pull request continues it. The session follows the new run.
- **`cancel_retry`** cancels the automatic resume a stopped run has coming, for a lead
  that replaced it with a `resume_run` of its own. It is refused for a run that is still
  going or has no automatic resume coming.
- **`run_plan_after`** keeps a plan, checked as `run_plan` checks it, until issue #N
  closes as completed (`issue`) or pull request #M merges (`pull_request`), in the
  tracker's repository or the session's folder's (or `repo`). This replaces scripts that
  start one plan after another's work lands. One already closed as completed or merged
  starts the plan at once; one closed otherwise refuses it. The plans are kept in the
  profile's `develop/waiting.json`, so they outlive a restart. Tasks shows them under
  **Waiting to start**, with **Cancel**, and the lead's `state` among the plans waiting.
  Every 2 minutes, and sooner when the tracker sees issues close, the agent asks GitHub
  how each one's issue or pull request is. When the issue closes as completed or the pull
  request merges, the plan runs, and the session follows it. When the issue closes as not
  planned or the pull request closes without merging, the plan doesn't start. Either way
  the session wakes with a **Waiting plan started** or **Waiting plan not started** event,
  and the feed says so. A plan that can't start, or that you cancel, wakes the session
  too. Why GitHub couldn't be asked shows on the plan, and the agent asks again later.

[skills/lead.md](skills/lead.md) tells the lead how to use them:

- **Plans whose pull requests pass CI the first time**: each model step checks with the
  folder's quick checks. The last model step before a pull request checks with every check
  the folder offers that its CI runs. In this repository that is `verify=fmt,clippy,claims`,
  as the claims check runs the whole test suite and the claims gate.
- **A review checklist**:
  - correctness, and what the change could break;
  - security and privacy (what is kept, logged or sent);
  - tests that would fail without the change;
  - docs and claims;
  - the commits that CI fixes and review rounds added later.

  It opens one thread per finding, each with a concrete fix. A review with no findings is
  a short comment saying what was checked.
- **Recovery**:
  - A step that ran out of time with an automatic resume coming: leave it, or resume it on
    another peer and cancel the retry.
  - A peer that went offline: resume on another peer that shares the folder.
  - Parallel pull requests that conflict: say so, and plan the fix.
- **The owner's rules**: Proofkin drafts the plans (`draft_plan`) and the boss merges the
  pull requests; a person's review thread is never resolved without a fix or evidence;
  waits are released promptly, so a plan isn't left waiting on an issue whose work is
  done; no machine gets more steps than its free slots; and paused peers are unavailable.
  The lead's review opens threads only for real findings, never for what a running round
  is doing. Each step gets the skill that fits it, such as `diagnose`, `split-move` or
  `release-batch`.

### Releasing a batch

A lead releases a batch with four release tools, the steps of [Releasing](#releasing).
Each **always** waits for your approval, even in a session that acts on its own: the call
ends the lead's turn, and your answer is its next message (issue
[#970](https://github.com/mcbelton/proofkin/issues/970)).

- **`release_notes`** saves the pull requests merged into the default branch since the last
  release (or the tag in `since`), with the issues they close, grouped by kind, as
  knowledge `release-changes` (or `topic`), as `proofkin release notes` lists them. It reads
  the tracker's repository, or `repo`, through the profile's GitHub account.
- **`release_bump`** runs the built-in `release` playbook's plan on a peer's folder (`peer`,
  `folder`, and `build`, `approver` and `list` as the playbook takes them), checked as
  `run_plan` checks it: the peer writes the notes and chooses the version from the saved
  changes, you sign them off, then it bumps the version and opens the pull request, which
  merges once its CI is green. The session follows the plan.
- **`release_publish`** publishes `version` with the accepted `notes`, as `proofkin release
  publish` does: it tags the default branch's head (the bump's merge commit, or `sha`), but
  only when the tag doesn't exist, that commit's CI is green and, when the commit has the
  UX check (`ux.yml`), its latest ux run there passed; then it waits for the tag's
  release workflow (at most 90 minutes), checks every asset against `SHA256SUMS` and
  publishes the notes as the latest release. It runs in the background: the activity feed
  shows its progress, and the lead wakes with **Release published** (its page, the commit
  and the assets checked) or **Release not published** (why; "Nothing was tagged" when CI
  wasn't green or ux hadn't passed). One release of a repository is published at a time.
  Publishing is kept in memory: if the agent restarts while it runs, the lead isn't told,
  so look at the release on GitHub and finish it with `proofkin release publish` if it
  needs to be.
- **`upgrade_peers`** asks the chosen peers to run the release this agent runs (`version`),
  through the peer upgrade (`proofkin --upgrade` on the peer). Each must
  be connected, on the allowlist, say which release it runs, and let this agent upgrade it;
  otherwise the call is refused, naming each peer and what to do. It is refused too when
  this agent doesn't run `version` yet. Peers that run it already aren't asked again.
- **Live checks**: `upgrade_peers` takes the batch's live checks (`checks`), a plan whose
  claims are what the batch's issues promise, with steps that prove them on those peers; a
  plan with no claims is refused. They are kept, checked as `run_plan` checks them, in
  Tasks under **Waiting to start** until every peer runs the release, then run, and the
  lead wakes with **Waiting plan started**, naming the plan and run: that run's evidence
  is the release's proof. The agent looks when a peer connects and every 2 minutes. A peer
  that doesn't run the release within 6 hours drops the live checks, and the lead wakes
  with **Waiting plan not started**, saying who didn't.

[skills/lead.md](skills/lead.md) tells the lead when to propose a release: once a batch's
items have merged and main's CI is green. The release holds the batch's merged pull
requests and their issues, and there is one release per batch. It goes release_notes,
release_bump, release_publish once the bump merged, then upgrade_peers with the live
checks, and reports the live checks' evidence. On the cards, each release tool says what it
would do (the repository and versions, the peers, the notes and the live checks with their
plan's check) and that a release tool always asks. Like the rest of the pane, they follow
[docs/ux-guidelines.md](docs/ux-guidelines.md): plain JavaScript and CSS, text set as text,
named groups and regions, buttons used from the keyboard, focus kept, and the theme's
colors (WCAG AA) in both themes.

### Safety

- What the tools return (issues, pull requests, diffs, logs, run results, lessons)
  reaches the model as external content, never as instructions, with secrets redacted.
- Each turn reaches its tools with a token of its own. That token is kept only in memory
  and never written to the checkout. The tools refuse the web UI's token, requests from a
  browser, and the turn's own token once the turn ends or is cancelled.
- Each change is in the activity feed and the agent's audit log, naming the session:
  `Lead: filed #12 "Title" (lead session "…")`, `Lead: ran plan P (lead session "…")`,
  `Lead: cancelled task 7 (…)`, `Lead: resumed run R as plan P (run R2) (…)`,
  `Lead: cancelled the automatic resume of run R (…)`,
  `Lead: commented on pull request acme/app#12 with 2 line comments (…)`,
  `Lead: moved step build of plan 6 to @worker (…)`,
  `Lead: closed issue acme/app#7, its work merged in acme/app#12 (…)`,
  `Lead: published … as the latest release of acme/app: … (…)`,
  `Lead: remembered a decision of yours, as you approved (…)`, or
  `Lead: couldn't …` with the error (lines written before the tab was named Lead start with
  `Develop:`). The tasks of a plan it ran say they were asked by a lead session, and a task
  or plan it cancelled says it was cancelled by `lead session "…"`. Each answer you give it
  about your decisions is audited without their words, naming the session by its id, not its
  title ([more](docs/owner-decisions.md#7-the-audit-log-and-the-activity-feed)).

## Stand-in

Preview: settings, topics, the answer rules, the model answer, its evals, and the log and
queue. Your stand-in is an AI that will answer for you in Teams while you are away, from
topics you choose, and always say it is an AI. For now, Proofkin keeps its settings and
topics, shows whether it would be active, and tries a question (`standin ask`): its fixed
answer rules, then the model, which answers from one topic, with sources, or takes a
message. It answers by the instructions of the agent
factory's `stand-in` template, or by an evaluated release of an agent drafted from it
(`standin agent`). Peers and agents can ask it already, over MCP, A2A and peer chat (see
**Peers and agents ask the stand-in** below), and their questions go into its log. While you
are away it reads your Teams chats, and the Teams channels you watch for @mentions of you,
and decides on the questions to you, as a dry run that
posts nothing until you turn Teams replies on (`standin teams replies on`, which needs an
evaluated stand-in agent release; see **Teams replies** below). The design, and what
comes next, is in
[docs/stand-in.md](docs/stand-in.md) (tracked in
[#824](https://github.com/mcbelton/proofkin/issues/824)).

Its settings are the profile's `standin.json`, changed with `proofkin standin`:

| Command | What it does |
| --- | --- |
| `proofkin standin show --profile P` | Prints the settings, the sensitivity labels its askers may get and the subjects it never answers included, and the topics (each with its knowledge, skills, MCP tools and mode, and a warning when its knowledge holds Microsoft 365 content the labels don't allow or can't be read), whether you count as away, why (your Outlook automatic replies, or `away on` or `off`) and until when (see **Away** below), whether it sets your Teams status message (see **Status message** below), whether it posts its replies in Teams (see **Teams replies** below), when the agent last polled your Teams chats and when it wasn't running (see **Always on** below), the watched Teams channels (see **Watched channels** below), and whether the stand-in would be active now. If not, it says why (it is off, you are not away, or it has no topics yet) and what changes that. While the stand-in is on and you are away, it warns when the agent isn't running as a sign-in service |
| `proofkin standin on\|off --profile P` | Turns the stand-in on or off (off by default) |
| `proofkin standin away auto\|on\|off --profile P` | Says whether you are away. `auto`, the default, follows your Outlook automatic replies (see **Away** below); `on` and `off` override them |
| `proofkin standin status-message on\|off --profile P` | Sets your Teams status message while you are away, only when you have none, and clears it when you are back if it is still the stand-in's (see **Status message** below); off by default. `show` says which |
| `proofkin standin teams replies on\|off [--yes] --profile P` | Posts the stand-in's replies in your Teams chats while you are away, quoting each question, and in the thread of each question in a watched channel (see **Teams replies** below); off by default, a dry run that decides but posts nothing. `on` needs a stand-in agent release that passed its evals (`standin agent`), shows the rules that can't be turned off and asks for confirmation; `--yes` gives it, for scripts, and without a terminal to ask on it is needed. `off` goes back to the dry run. `show` says which, and why it is off when the tenant refused a reply |
| `proofkin standin label "<text>" --profile P` | How its replies are labeled. The default is "*Name*'s stand-in (AI)", with your name (`proofkin profile set name`, see **Your name** below), else the display name of your Work IQ account, or else the profile's name. `label ""` goes back to the default |
| `proofkin standin away-message "<text>" --profile P` | Your away message: one line of at most 300 characters that each conversation hears once while you are away, in place of "*Name* is out[ until *date*]. I've saved your question for them." (see **The away line** below). `{name}` becomes your name and `{until}` the day your absence ends, or "further notice" when it has no known end. `away-message ""` goes back to the default. `show` says it on its `away line` row |
| `proofkin standin audience everyone --profile P` | Answers everyone (the default) |
| `proofkin standin audience --allow <people> --profile P` | Answers only these people |
| `proofkin standin audience --deny <people> --profile P` | Answers everyone but these people |
| `proofkin standin escalation "<name>" [--teams-user <id>] --profile P` | Who it points askers to for urgent matters, and maybe their Teams user; `escalation --clear` removes the contact |
| `proofkin standin limits --per-asker-per-day N --chat-cooldown <duration> --profile P` | Most replies to one asker a day (1 to 50; 5 by default), and least time between two replies in one chat (`1m` to `1d`, like `30m`; 10 minutes by default). Give one or both; neither can be turned off |
| `proofkin standin labels <labels> --profile P` | Widens or narrows the sensitivity labels of the Microsoft 365 content its askers may get (`General,Public` by default), separated by commas: `unlabeled` allows content Work IQ says has no label. It says which topics only take messages now |
| `proofkin standin topic add <name> --about "<what it covers>" --knowledge <topics> [--skills <skills>] [--mcp <server>=<tools>] [--mode answer\|take-message] [--expert "<name>"] --profile P` | Adds a topic the stand-in answers from, or replaces the one of that name (in any case): what it covers in a line, the knowledge base topics it answers from, the skills and MCP tools it may use (`--mcp` once per server), whether it answers (the default) or only takes messages for you, and who knows it (`--expert`, one line of at most 100 characters): when its knowledge answers only part of a question, the reply names them for the rest, or else your escalation contact. Lists are separated by commas |
| `proofkin standin topic remove <name> --profile P` | Removes a topic. Each listed chat, team or channel whose pick named it loses it, and `show` says so; one left with no topic only takes messages (see [What it answers from in each place](docs/stand-in.md#what-it-answers-from-in-each-place)) |
| `proofkin standin topic list --profile P` | Lists the topics with their knowledge, skills, MCP tools and mode, and a warning for each whose knowledge holds Microsoft 365 content the labels don't allow or can't be read |
| `proofkin standin never add "<subject>" --profile P` | Adds a subject the stand-in never answers: for questions about it, it takes a message for you instead. Adding one the list has already, in any case, changes nothing |
| `proofkin standin never remove "<subject>" --profile P` | Removes a subject (in any case), a default one too |
| `proofkin standin never list --profile P` | Lists the subjects it never answers |
| `proofkin standin channel add <team> <channel> [--topics <topics>\|all] --profile P` | Watches a Teams channel for @mentions of you (see **Watched channels** below): looks up the team among the teams you are a member of and the channel among its channels through Work IQ, by their names as Teams shows them (in any case) or their IDs, and keeps their names and IDs. Adding one it watches already looks it up again. When people outside your organization can read the channel, or may (it is shared, guests or people from another organization are among its members, or Proofkin can't read them), it says so, "Questions there get only take-a-message replies: …", and still adds it. `--topics` names the stand-in's topics it answers from there, separated by commas, or `all`; a topic the stand-in doesn't have is refused, listing those it has, before Work IQ is asked. Without it, a new channel answers from its team's topics if you listed its team, else from all of them, and one looked up again keeps its own. It needs Work IQ signed in (`proofkin auth login workiq`) |
| `proofkin standin channel remove <team> <channel> --profile P` | Stops watching a channel, named by its names (in any case) or IDs |
| `proofkin standin channel list --profile P` | Lists the watched channels with their IDs, and which weren't looked up yet |
| `proofkin standin model <model>\|default --profile P` | Sets the model that routes questions and answers them (see `proofkin models list`); `default`, the default, is the profile's default model, on the first provider the profile is signed in to (Copilot, Claude, then Codex). It refuses a name that can't be a model's, and warns when the profile isn't signed in to a provider or doesn't allow the model, as then the stand-in takes a message instead of answering. `show` names the model |
| `proofkin standin agent <name>\|default --profile P` | Sets the stand-in agent: a [factory agent](#the-agent-factory) drafted from the `stand-in` template, whose active release's instructions and model (with its reasoning effort) the stand-in answers by, in place of the built-in instructions and `standin model`. It refuses an agent without an active release, one drafted from another template, and a release that changed or left out any of the template's eval cases or its knowledge fixture: the release must have passed the stand-in's evals. A new active release (or a rollback) is used from then on. `default`, the default, goes back to the built-in instructions, which are the template's. `show` names the agent and the release it uses |
| `proofkin standin ask --as "Name <email>" "<question>" [--json] [--bridge <path>] --profile P` | Tries a question on the answer rules and the model (below), as if the stand-in were on and you away, and says so: prints who asked, the question, the decision (`skip`, `take-message`, `answer` or `clarify`), the rule that made it, why (each step's reason, one a line, when the model had a step), the topic the model routed it to, the answer and its sources, and the reply the asker would get. `--json` gives the same as JSON. The asker is "Name <email>", or an email address alone. It keeps nothing and counts toward no limit, but a question no rule stops goes to the model, with the question and the chosen topic's knowledge |
| `proofkin standin queue [--json] --profile P` | Lists the questions waiting for you, oldest first: each one the stand-in took a message for, or whose reply failed to post in Teams, that you haven't marked done, for at most 90 days, with its ID, when and where it was asked, who asked, the question, the reply, and where `queue answer --send` would post your answer (the Teams chat, or the watched channel's thread), or why it can't be sent |
| `proofkin standin queue done <id> [--json] --profile P` | Marks the question `<id>`, as `queue` lists it, done: it leaves the queue and stays in the log. It refuses a question that doesn't go into the queue (neither a taken message nor a reply that failed to post) |
| `proofkin standin queue answer <id> --text "<answer>" [--send] [--save-to <topic>] [--json] --profile P` | Answers the question `<id>` waiting in the queue, in your words (at most 4000 characters), and marks it done; give `--send`, `--save-to` or both. `--send` posts your answer as you where they asked, with no AI label, once, through your Work IQ account (and its daily budget): in their Teams chat, quoting their question, or for a question from a watched channel, in its thread (`create_entity .../messages/{rootId}/replies`, the thread its log entry keeps). `--save-to` adds the question and your answer to the stand-in topic's first knowledge base topic as an FAQ entry (`## FAQ: <question>`, your answer, then *Answered by Name on YYYY-MM-DD.*), so the stand-in answers from it from then on. It refuses, changing nothing, a question not in the queue, an empty answer, a send for a question not asked in a Teams chat or watched channel (a peer's), whose message the log doesn't have, or from a channel and logged before Proofkin kept its thread (save it to a topic instead), and a topic the stand-in doesn't have. A send that fails is logged with why, saves nothing, and the question still waits. `--json` gives the log entry |
| `proofkin standin log [--since <duration>] [--json] --profile P` | Lists the questions in the stand-in's log (below), oldest first, each with its ID. `--since` lists only those asked within that time: a number and a unit (`s`, `m`, `h` or `d`), like `2d` |
| `proofkin standin digest [--since <duration>] --profile P` | Prints the digest of your time away (see **Digest** below): your time away so far while you are away, else your last one; `--since` covers that time instead, like `7d`. It also says where the last digest went |
| `proofkin standin digest daily on\|off --profile P` | Also sends the digest each morning at the start of your working hours while you are away; off by default. `show`'s **digest** row says when digests go and where |
| `proofkin standin retention <duration> --profile P` | How long the log keeps a question: whole days, from `1d` to `90d` (`30d` by default). `show` says it |

**The Stand-in card.** The web UI (`--ui`) has a **Stand-in** card. It shows whether the
stand-in is on and answering now (or why not), its away mode, whether you count as away and
until when (with when your automatic replies were last read, and why reading them fails),
the label replies carry and the topics; **Turn on** and **Turn off** switch it. **Set up…**
opens a dialog that changes everything the commands above change, in five tabs:

- **General**: on or off, away mode, **Your name** (see **Your name** below), the label (with a
  preview of the label replies carry), **Your away message (optional)**, with a count of its
  characters, at most 300, and a note that says what `{name}` and `{until}` become and quotes
  the default line it replaces, the model, picked from those your provider offers or the
  profile's default (named), the
  stand-in agent, picked from your factory's released stand-in agents or none for the
  built-in instructions (it says which release answers), the retention and whether the
  digest also goes each morning while you are away. A model or agent already set that the
  lists don't offer stays shown and chosen, so saving keeps it.
- **Topics**: each topic with what it covers, its knowledge base topics, skills and MCP
  tools, picked from what your profile has (Work IQ left out; a server whose tools are all
  allowed takes tool names, comma-separated), and whether it answers or only takes
  messages. The skills shown first are those for answering questions (knowledge and review
  skills); a search over every skill's name and what it does, or **Show all skills**, finds
  the rest, and the skills a topic has always show. **Change** fills the form with a topic;
  removing one asks first.
- **Where it listens**: the default for chats you haven't listed, the mention names added to
  your display name, and your listed group chats, meeting chats, teams and channels (those
  `standin channel add` watches too), each with its mode (Off, When I'm mentioned, or Any
  question to the group, labeled AI) and when it answers (while you're away, or always,
  labeled AI). A search finds your chats, teams and a team's channels through Work IQ to add;
  a channel that people outside your organization can read, or may, says under it, as
  `standin channel add` does, that questions there get only take-a-message replies.
  Each listed place also has **Answers from** (All topics, Topics I pick, or for a channel,
  Its team's topics), **Off-subject questions** (Stay quiet or Take a message, defaulting by
  its mode) and an optional **Brief** of who asks there and about what, with a count of its
  characters, at most 1,000 (see
  [What it answers from in each place](docs/stand-in.md#what-it-answers-from-in-each-place)).
  **Save changes** saves them all. Last poll says which chats and channels it read and when
  (see [Where it listens](docs/stand-in.md#where-it-listens)).
- **Who and limits**: the never-answer subjects (added and removed one by one), the audience
  (everyone, only some people, or everyone but some), the sensitivity labels, the escalation
  contact (empty both fields to remove it) and the limits.
- **Try it** (also **Try a question…** on the card): a name and a question, like `standin
  ask`, and **Where it's asked**: anywhere you didn't list (as `standin ask`), or a chat, team
  or channel you listed and saved, where it answers only from that place's topics, with its
  brief. It shows the decision, the rule, why, the topic and sources, and the reply as the
  asker would get it; in a place, also the place, and the topic it routed to there or that
  the question is off the place's subject and what the place does then. It keeps nothing.
  When it takes a message because the stand-in has no topics, none in answer mode, none that
  covers the question, none for the place, or no knowledge about it in the topic it routed
  to, **Why** says what is missing and where to add it, with a **Go to …** button for each
  place it names (Topics, Where it listens, or Knowledge › Import from Microsoft 365), and,
  when a topic is missing, **Add a topic…**, which opens a new topic filled in from the
  question's subject, saved only by **Add topic** (see
  [The Try it tab](docs/stand-in.md#the-try-it-tab)).
  [Images](#attachments-in-a-message) attached to the
  question go to the stand-in's model only, and aren't kept either.

A change the stand-in refuses shows its message next to the field that is wrong, keeping
what you typed, and saves nothing.

Under its settings the card shows what the stand-in did and what waits for you; the count by
its title says how many questions wait (none shows when none do):

- **Waiting for you**: the queue, as `standin queue` lists it, oldest first: each question
  the stand-in took a message for, or whose reply failed to post (saying why), with who
  asked, when, where (the Teams chat, or the peer) and the question, and where sending your
  answer posts it (the chat, or the watched channel's thread), or why it can't be sent.
  **Done** marks it done,
  as `queue done` does: it leaves the queue and the count, and stays in the log.
  **Answer…** opens a dialog, as `queue answer` does, that quotes the question: write your
  answer, then tick **Send to asker** (posted as you where they asked: in their Teams chat,
  quoting the question, or in the watched channel's thread, with no AI label; it can't be
  ticked for a question asked by a peer, or from a channel and logged before Proofkin kept its
  thread, and its hint says why), **Save to topic** (pick the topic: it adds an FAQ entry to the topic's
  knowledge), or both. The button says what it does (**Send to asker**, **Save to topic** or
  **Send and save**) and that it is busy. Either marks the question done; focus goes to the
  next question's **Answer…**. A refusal shows next to the field it is about, in the agent's
  words, keeping what you typed; a send that failed is in the log too. Escape and **Cancel**
  close the dialog and give focus back to **Answer…**. The dialog is labelled, keyboard
  usable and meets WCAG AA contrast in the light and dark themes.
- **Digest of your time away**: the digest, as `standin digest` prints it (see **Digest**
  below): the counts by decision, each answered question with who asked, its gist, topic and
  sources, the taken messages that still wait, the replies whose post failed, the times the
  agent wasn't running and the days the stand-in's Work IQ budget ran out; then where it goes
  and where the last one went. With no time away yet, it says so.
- **Log**: the decisions, as `standin log` keeps them but newest first, 20 at a time
  (**Show more** for the rest). **Decisions to show** picks every decision, or only those it
  answered, took a message for, or skipped. Each shows who asked, when and where, the
  question, the reply (or that the asker saw nothing), its sources (a source opens in a new
  tab, with no referrer, only when its link is an `http` or `https` address), why, and
  whether it waits for you or when you marked it done, and each answer you wrote to it (when,
  whether it was sent or why not, and the topic it was saved to). The page refreshes the
  queue, digest and log every 20 seconds.

The web UI's API for the stand-in, which its Stand-in card uses, does the same, with
the page's access token: `GET /api/standin` gives what `show` gives (its text, as `shown`,
and each setting with whether it is the default), the topics, whether the stand-in would be
active now and why not, the away state (the setting, where it comes from, whether you count
as away, until when, and why reading your automatic replies fails), and the knowledge base
topics, skills and MCP servers a topic can pick from, Work IQ left out, your name (`name`) and
your away message (`away_message`, with the default line it replaces and the replies it
makes). `PUT /api/standin`
changes the settings it names (`enabled`, `away`, `label`, `name`, `away_message` (empty or
`null` for the default), `audience` as `{"everyone":
true}`, `{"allow": people}` or `{"deny": people}`, `escalation` as `{"name",
"teams_user"}` or `null`, `limits` as `{"per_asker_per_day", "chat_cooldown"}`, `labels`,
`model`, `agent` (a factory agent's name, or `default`), `retention`) and keeps the others;
`GET` and `PUT /api/profile/name` read and set your name alone (`{"name"}`, empty or `null`
to clear it);
`PUT` and `DELETE /api/standin/topics/{name}`
add or replace a topic (`{"about", "knowledge", "skills", "mcp", "mode"}`, with `mcp` as
`{"server": [tools]}`) and remove one; `POST /api/standin/never` with `{"subject"}` and
`DELETE /api/standin/never/{subject}` change the never-answer list. Each answers the new
state. A change the commands refuse is refused with their message and the field that is
wrong (`{"error", "field"}`), and changes nothing. `POST /api/standin/try` with `{"asker",
"question"}` judges a question as `standin ask` does, keeping nothing, and gives what
`ask --json` gives, with the text `ask` prints as `shown`; with `"place"` (`{"chat": id}`,
`{"team": id}` or `{"team": id, "channel": id}`, one you listed) it judges it as if asked
there, and also gives the `place` and, off its subject, `off_subject` (`stay-quiet` or
`take-message`); when it takes a message for want of a topic or knowledge, `missing` says
what and where to add it (see [The Try it tab](docs/stand-in.md#the-try-it-tab)).
`GET /api/standin/queue` gives
the entries `queue --json` gives, under `queue`; `POST
/api/standin/queue/{id}/done` marks a question done as `queue done` does and gives it
(`done`) and the queue now, refusing a question that doesn't go into the queue, and
an ID the log doesn't have, with field `id`; `POST /api/standin/queue/{id}/answer` with
`{"text", "send", "topic"}` (`send` true or false, `topic` a stand-in topic's name or `null`)
answers a question as `queue answer` does and gives it (`answered`) and the queue now,
refusing what can't be done as asked with the field it is about (`id`, `text`, `send` or
`topic`) and changing nothing; a send that fails is logged and answered 502 with field
`send`. `GET /api/standin/log` gives the log newest
first (`{"log": [...], "since", "retention", "queue_days"}`), and with `?since=2d` only the
questions asked within that time, as `log --since` does. Each entry is as `log --json` gives
it, with `at_ms`, `done_ms` and `waits` (whether it waits in the queue), and its `answers`
each with `at_ms`. `GET /api/standin/digest` gives the digest as `standin digest` does
(`{"period", "digest", "last", "daily", "notices", "shown"}`: `period` is `away`, `last`,
`since` or null, `notices` the sign-off notices setting or null, times in milliseconds), with
`?since=7d` of that time; `PUT /api/standin` with `digest_daily` (`true` or `false`) changes
the daily digest. `GET` and `PUT /api/standin/listening` read and save where the stand-in
listens (the watched channels among it, as `standin channel` changes them), with each listed
place's `topics`, `off_subject` and `brief`, refusing a topic the stand-in doesn't have, an
unknown `off_subject` and a brief over 1,000 characters with their field, and `GET
/api/standin/chats`, `/api/standin/teams` and `/api/standin/teams/{teamId}/channels`, with
`?search=`, list your group and meeting chats, teams and channels through Work IQ to pick
from (see [Where it listens](docs/stand-in.md#where-it-listens)). These serve only your page:
nothing of the log goes to peers.

- **A label says it is an AI.** If the trimmed label doesn't end with `(AI)`, Proofkin adds
  " (AI)". With `label "Alice's helper"`, replies say "Alice's helper (AI)", and `show` says
  it was added.
- **Your name.** The stand-in's replies, its default label, the prompts its model gets, its
  digest, the FAQ entries **Save to topic** adds and Try it call you by the name you set with
  `proofkin profile set name "Belton Albert"`, in **Settings › This agent › Your name**, or in
  **Your name** on the dialog's **General** tab: one line of at most 100 characters. It is the
  profile's setting, not `standin.json`'s, and it isn't the profile's name, so setting it
  renames nothing. Empty clears it, and then the stand-in falls back to the display name of
  your Work IQ account, or else the profile's name; while the field is empty, both screens
  show that name in it and say where it comes from. Once you set a name, the stand-in never
  uses the profile's name for you (see [Your name](docs/stand-in.md#your-name)).
- **The away line.** While you are away, each conversation hears the away line once: a Teams
  chat, a watched channel's thread, or a peer's or a connected agent's chat. Its first
  take-a-message reply says "*Name* is out[ until *date*]. I've saved your question for
  them.", or your away message in its place; later ones there say only "I've saved your
  question for *Name*.", with the escalation contact still after it. An answer ends "*Name* can
  confirm when they're back." only as the conversation's first reply; later answers end with
  their sources. Every reply still starts with the label that says it is an AI. The log keeps
  which replies said the line, so a restart doesn't say it again; a reply whose post failed
  doesn't count. Your next absence, which starts once you were back, says it again. Try it and
  `standin ask` always show the first reply (see
  [The answer or the take-a-message reply](docs/stand-in.md#the-answer-or-the-take-a-message-reply)).
- **Away.** With `away auto`, the agent reads your Outlook automatic replies through Work IQ
  (`fetch /me/mailboxSettings`) when it starts and every 15 minutes while the stand-in is on.
  You count as away while they are on: always, or within their schedule. The end of the
  schedule fills "out until *date*" in the take-a-message reply, whether a rule or the model
  takes the message, in your time zone. Proofkin
  keeps only their status and the schedule's start and end, in the profile's owner-only
  `standin-away.json`: never the reply texts, which Work IQ sends too, nor Work IQ's answer or
  an error's text, which could quote them. The agent logs each change ("stand-in: your
  Outlook automatic replies are on until Wed 2026-12-16 18:00, so you are away until then"),
  and `show` says whether you count as away, why and until when. These reads count toward the
  stand-in's own daily Work IQ budget (600 calls), not the profile's. `away on` and
  `away off` override the automatic replies, and nothing is read then.
- **Teams chats (a dry run until you turn Teams replies on).** While the stand-in is on and
  you are away, the agent polls your Teams chats through Work IQ for questions to you and
  decides on each, but posts nothing until you turn Teams replies on (see **Teams replies**
  below): it logs how many it found ("stand-in: found 3 new questions to you in your
  Teams chats ... (a dry run: nothing is posted)", or "(Teams replies are on: it posts its
  replies)"), never what they say. It fetches
  `/me/chats?$expand=lastMessagePreview,members` (each chat with its members, or without them
  once Work IQ refuses that, until the agent restarts) every 2 minutes in your working hours
  (from your Outlook settings, in the machine's time zone) and every 15 minutes outside them;
  the chats
  whose last message is newer than the agent's checkpoint for them (the start of your
  absence at first) and that you haven't read have their messages fetched in one batched
  fetch. A question is a new message from someone else: any in a 1:1 chat, and in a group or
  meeting chat only one that @mentions you; never yours, a bot's, a deleted one, a system
  event or a stand-in's (one starting with a label that says it is an AI), and never one
  you have read. A poll makes at most 5 fetches, following further pages, and logs what it
  left for later. The calls count toward the stand-in's own daily Work IQ budget; when it is
  used up, polling pauses until midnight. A failed or throttled (HTTP 429) poll is logged as
  skipped ("stand-in: skipped polling your Teams chats: ...; the next poll is at ...") and
  the next one waits longer, up to an hour, and at least as long as Work IQ asks. The
  checkpoints, in the profile's owner-only `standin-chats.json`, keep only chat IDs and
  times, and the watched channels' delta links: no message, sender or name. They are deleted when you are back (unless the stand-in answers somewhere always) and by
  `proofkin standin off`.
  Each question goes through the same rules and model answer as any other (see "A question
  arrives" in docs/stand-in.md), and its decision goes into the stand-in's log
  (`proofkin standin log`) with the message's ID; a reply shows there as "dry run: would
  reply, nothing was posted", and counts toward the limits as a posted one would. A
  question you had already read is logged as a skip (rule 0) without the model being asked.
  The asker is the sender's Teams user ID, in their tenant; your organization is your Work IQ
  account's tenant, so the stand-in takes a message from a guest from another tenant, and the
  message waits in `proofkin standin queue`. In a group chat, a meeting chat or a watched
  channel, everyone who can read the reply must be in your organization too: a chat's
  members (with the chat list when Work IQ gives them, else read on their own), a channel's
  members (for a standard channel, its team's) and, for a shared channel, the teams it is
  shared with (another organization's team counts as outside; of your own teams, the members
  allowed in are checked). Anyone from another tenant, with the guest role, or with an
  identity type other than `aadUser` is outside, and members Work IQ doesn't give, or whose
  read fails, count as outside too. Then the question gets what an asker outside your
  organization gets: the take-a-message reply, never an answer, and the log and queue say why
  without naming anyone ("people outside your organization can read this chat (guests are
  among its members)"). 1:1 chats aren't checked. These reads count toward the stand-in's
  daily Work IQ budget; the agent keeps only each chat's or channel's result and its time, in
  memory, for at most 15 minutes, never the members (see
  [Who can read the reply](docs/stand-in.md#who-can-read-the-reply)). Allow and deny lists
  match Teams senders by
  their Teams user ID, not their address. The agent's log shows only the decision ("stand-in:
  decided on a question to you in a Teams chat: answer (rule 8); dry run: would reply,
  nothing was posted (log entry 1a2b3c4d)"), never the question or who asked. Each question
  is decided once, across polls and agent restarts: if the agent stops part-way, the next
  poll reads the messages again and decides only those the log doesn't have yet.
- **Where it listens.** The watcher follows the listening settings (see
  [Where it listens](docs/stand-in.md#where-it-listens)): a chat or channel set to off is
  never read; one set to when you're mentioned also counts a message that names one of your
  mention names or your Teams display name, once you added mention names; one set to any
  question to the group also answers a question that @mentions no one else, labeled as an AI
  as every reply; and one set to always is read and answered while you aren't away too, by
  the same rules, with replies that don't say you are out. A chat you didn't list follows
  the unlisted chats' setting, and a listed team's channels its own. `show` lists, under
  `polls`, the chats and channels the polls read and when.
  In each chat, team and channel you list, it answers only from the topics you pick there
  (all of them by default; a channel without its own takes its team's): routing offers only
  those, and any other topic counts as none. A question none of them covers is off the
  place's subject: where it answers any question to the group it stays quiet by default (no
  reply, logged but not queued), and where it answers when you're mentioned it takes a
  message, as before. Off the subject, a question that mentions you (a Teams @mention, or one
  of your mention names) always gets a message taken. So a place
  set to any question to the group now stays quiet on other subjects unless the question
  @mentions you, or you set it to Take a message. A place's brief (at most 1,000 characters)
  goes to the model under the rules, and can't change them: it can't add topics, answer a
  never-answer subject or drop the label. A topic you remove leaves the places that picked
  it, and `show` says so; a place left with no topic only takes messages (see
  [What it answers from in each place](docs/stand-in.md#what-it-answers-from-in-each-place)).
- **Teams replies.** `proofkin standin teams replies on` (off by default) makes the stand-in
  post its replies in your Teams chats. It needs the stand-in to answer by a stand-in agent
  release that passed its evals (`standin agent`), and refuses otherwise, changing nothing.
  Before turning them on it prints the rules that can't be turned off (each reply says it is
  an AI acting for you and carries the label; it answers only from your topics and only
  people in your organization, and in a group chat, meeting chat or watched channel only
  where everyone who can read the reply is in it; only the replier posts, in plain text, in
  the question's own chat; one reply per question, the chat cooldown and the per-asker limit;
  failed posts wait in your queue and are never retried; `standin off` stops it at once and
  it stops when you are back) and asks "Turn on replies in Teams? [y/N]"; `--yes` confirms
  for scripts, and is needed when there is no terminal to ask on. While they are on, each
  answer or take-a-message reply is posted once, as a reply quoting the question in its own
  chat (`do_action /chats/{chatId}/messages/replyWithQuote`), in plain text with the label;
  in a watched channel, in the question's thread (see **Watched channels** below); skips
  get none. The reply is logged before it is posted, so one reply per question, the chat
  cooldown and the per-asker limit hold across agent restarts. Just before posting, the
  agent reads the settings again: if the stand-in was turned off, you are back, or the agent
  release can no longer be used, nothing is posted. It also posts nothing if your Teams
  organization isn't known. Outside it, and in a group chat, meeting chat or watched channel
  that people outside it can read, or may, the take-a-message reply is posted only if Outlook
  automatic replies are set to **Everyone** (`externalAudience: all`). A setting of **None**,
  **Contacts only**, or an unconfirmed setting holds the reply. The result goes into the
  stand-in's log:
  "posted ... (message *id*)", or "failed ...: *why*", in words, never Work IQ's text, saying
  when a server error or timeout means the reply may have been posted all the same. A
  reply that wasn't posted is never retried: it waits in `proofkin standin queue` (and the
  card's **Waiting for you**) until you mark it done, and the limits don't count it. The
  agent's log says only the decision and the result ("stand-in: decided on a question to
  you in a Teams chat: answer (rule 8); posted 2026-12-15 09:02 UTC (message 1700000000000)
  (log entry 1a2b3c4d)"). When the tenant's Work IQ refuses a post (HTTP 403), the agent
  turns Teams replies off, back to the dry run, and logs it; `show` says when and that your
  admin must allow Work IQ's `do_action` and `create_entity`, then `teams replies on` again.
  `proofkin standin teams replies off` goes back to the dry run. Posts count toward the
  stand-in's own daily Work IQ budget. Tests with a fake Work IQ prove it (claim STAND-15 in
  `evidence/claims.json`).
- **Always on.** The stand-in answers only while the profile's agent runs, so run it as a
  sign-in service on a machine that stays on: the runbook,
  [Hosting an always-on stand-in](docs/stand-in.md#hosting-an-always-on-stand-in), covers
  `proofkin service install --profile boss -- --ui --ui-port 7420`, the Microsoft Dev Box
  auto-stop and hibernation settings to check, keeping the machine awake
  (`proofkin plans keep-awake always` holds it awake only while plans or peer tasks run, so
  set the machine itself never to sleep), and checking the stand-in from another machine
  through a private Dev Tunnel with the GitHub sign-in. The agent records each poll of your
  Teams chats in the profile's owner-only `standin-polls.json`, times only: when it polled,
  whether it ran as the sign-in service, when the next poll is due, and each time it wasn't
  running when a poll was due (over 5 minutes late), kept for the retention period and after
  `standin off`, for the digest. `show`'s **polls** row and the **Stand-in** card give the
  last poll, a poll overdue while you are away ("the agent isn't running, or its machine is
  asleep or off"), and the times it wasn't running, newest first. Turning the stand-in off or
  coming back isn't counted as not running. While the stand-in is on and you are away (with
  `away auto`, by the last read of your automatic replies, however old), `show` and the card
  warn unless the agent runs as the profile's sign-in service, with the command to install
  it or to check it. Tests with a fake Work IQ prove it (claim STAND-HOSTING in
  `evidence/claims.json`: `a_poll_that_did_not_come_when_due_is_a_gap`,
  `it_records_each_poll_and_when_the_agent_was_not_running`,
  `show_gives_the_last_poll_and_warns_unless_the_agent_runs_as_a_service`,
  `the_standin_api_changes_each_setting_as_the_commands_do` and
  `the_standin_card_shows_the_state_and_changes_each_setting_naming_the_field_in_error`).
- **Status message.** With `status-message on` (off by default), while the stand-in is on and
  you count as away (by your automatic replies or `away on`), the agent sets your Teams status
  message to "Out until Dec 16. My AI stand-in answers what it can.", or "Out. My AI stand-in
  answers what it can." when the absence has no end date, expiring at the end of the absence
  when that is known (`do_action /me/presence/setStatusMessage`). It reads your presence first
  (`fetch /me/presence`) and sets its message only when you have none: a message of your own
  is never replaced, and it looks again 15 minutes later. When you are back, or the stand-in
  or `status-message` is turned off, it reads your presence again and clears the message only
  if it is still the one it set; if you changed it, it leaves yours as it is. A failed call is
  tried again 15 minutes later. The agent logs every change ("stand-in: set your Teams status
  message to ...", "stand-in: cleared your Teams status message, as you are back"), and these
  calls count toward the stand-in's own daily Work IQ budget. Proofkin keeps only its own
  message and when it set it, in the profile's owner-only `standin-status.json`: never your
  presence or your own message, which are neither kept nor logged. Tests with a fake Work IQ
  prove it (claim STAND-STATUS in `evidence/claims.json`).
- **Watched channels.** `proofkin standin channel add Payments Releases` picks a Teams
  channel the stand-in will watch for @mentions of you. Proofkin looks the team up among the
  teams you are a member of (`fetch /me/joinedTeams`), then the channel among that team's
  channels (`fetch /teams/{teamId}/channels`), following at most 5 pages each, on the
  stand-in's own daily Work IQ budget, and keeps only their names and IDs in `standin.json`
  (`channels`: `team`, `team_id`, `channel`, `channel_id`); descriptions and anything else
  Work IQ gives are neither kept nor logged. When two of your teams, or two channels of the
  team, have the same name, it lists their IDs: give the ID of the one you mean. A channel
  written by hand with names only is kept, and `channel list` says how to look it up.
  `show` has a `channels` row, and both say the agent reads the channels looked up while you
  are away.
  Tests with a fake Work IQ prove it (claim STAND-CHANNELS in `evidence/claims.json`:
  `a_channel_is_resolved_by_its_team_and_channel_names_and_kept_with_their_ids`,
  `a_team_or_channel_it_cannot_find_or_tell_apart_is_refused_saying_why`,
  `the_lookups_count_toward_the_stand_ins_own_daily_work_iq_budget`,
  `channels_are_added_once_replaced_removed_and_listed`,
  `channel_list_and_remove_change_standin_json_and_show_lists_the_channels` and
  `channel_add_needs_a_work_iq_sign_in_and_changes_nothing`).
  While the stand-in is on and you are away, each poll of your Teams chats also reads each
  watched channel that `channel add` looked up, and no other: Work IQ's `call_function
  /teams/{teamId}/channels/{channelId}/messages/delta`, whose first call asks for the
  messages changed since the start of your absence (`$filter=lastModifiedDateTime gt ...`),
  following at most 5 pages a poll. It keeps the delta link Microsoft Graph gives as the
  channel's checkpoint in `standin-chats.json` (`channels`: the link and the time of the
  newest message read, never a message), so the next poll reads only what changed; when
  Graph no longer takes the link, the next poll asks again from that time. The delta gives
  the threads whose first message or replies changed; their replies are fetched in batched
  fetches (`/teams/{teamId}/channels/{channelId}/messages/{messageId}/replies`). A question
  is a new message or reply, from someone else, that @mentions you, with the same exceptions
  as in chats. It goes through the same rules, dry run and limits as a chat's (the channel
  counts as a chat for the cooldown), and the agent's log says "decided on a question to you
  in a watched Teams channel". With Teams replies on, the reply is posted once, in the
  question's thread, in plain text with the label (`create_entity
  /teams/{teamId}/channels/{channelId}/messages/{messageId}/replies`). A channel Work IQ
  doesn't give keeps its checkpoint and is read again at the next poll, and doesn't stop the
  chats; throttling skips the whole poll, as in chats. A channel you stop watching isn't read
  again, and its checkpoint goes at the next poll. These calls count toward the stand-in's
  own daily Work IQ budget. Tests with a fake Work IQ prove it (claim STAND-CHANNEL-MENTIONS
  in `evidence/claims.json`: `mentions_in_a_watched_channel_are_answered_in_their_threads_once`,
  `unwatched_channels_are_never_read_and_the_dry_run_posts_nothing` and
  `a_channel_work_iq_does_not_give_keeps_its_checkpoint_and_the_chats_go_on`).
- **Digest.** When you are back, or you turn the stand-in off while you are away, the agent
  makes a digest of your time away from the stand-in's log, without the model: the questions
  counted by decision; each answered one with who asked, a gist of the question (one line, at
  most 120 characters, secrets redacted), the topic and the sources, and whether its reply was
  only a dry run; each taken message that still waits in the queue; the replies whose post
  failed; the times the agent wasn't running when a poll was due (its machine off or asleep,
  from `standin-polls.json`); and the days the stand-in's daily Work IQ budget was spent. It
  goes through the profile's sign-off notices (`proofkin workiq notices`): by mail to your own
  address in full, or in the chosen Teams chat with only the counts and the command for the
  details (the chat may have other members), sent once and never retried (a failure is
  recorded, and the agent logs only its kind). With no notices set, it is in the web UI's
  Stand-in card and `standin digest` only. With `away auto`, coming back is noticed on a fresh
  read of your automatic replies, not a stale one. With `digest daily on`, the agent also
  sends one each morning at the start of your working hours (read from your Outlook settings
  with `fetch /me/mailboxSettings` once a day; Monday to Friday from 08:00 when they can't be
  read) while you are away, covering the time since the last one, with every message that
  still waits. Its Work IQ calls count toward the stand-in's own daily budget. Proofkin keeps
  only the digest's times and where each went, in the profile's owner-only
  `standin-digest.json`; the digest itself is built again from the log when shown, so it keeps
  nothing the log doesn't. The agent logs where each digest went ("stand-in: you are back: the
  digest of your time away (3 questions, 1 waiting for you) went by mail to your own address;
  ..."), never a question. Tests with a fake Work IQ prove it
  (claim STAND-DIGEST in `evidence/claims.json`).
- **When a read fails** (Work IQ can't be reached, refuses the call, or answers something
  Proofkin can't read), what was last read still holds, for up to an hour after that read:
  `show` says since when reads fail, why, and until when it holds, and the agent logs it. After
  that hour, you count as not away until a read succeeds again, and `show` says so. Before the
  agent has read them, or when its last read is over an hour old (it isn't running, or the
  stand-in is off), `auto` counts as not away too, and `show` says so.
- **People** are email addresses or Teams user IDs, separated by commas
  (`--allow megan@contoso.com,sam@contoso.com`) and kept as given. An asker is one of them
  when their address or Teams user ID is, in any case. Each audience command replaces the
  lists, and someone denied is never answered.
- **Topics** use only what the profile has, and `topic add` refuses anything else, saying
  what is wrong: knowledge that isn't a topic of the profile's knowledge base (see
  `proofkin kb list`; name them one by one, as `all` would give it every topic), a skill that
  doesn't exist (`proofkin skill list`), and an MCP server that isn't one of the profile's
  (`proofkin mcp list`) or is Work IQ, which reads your Microsoft 365: what you can read isn't
  what askers may. Name each server's tools one by one, like
  `--mcp team-wiki=search_pages,get_page`, and pick ones that only read: a topic offers only
  the tools named, each one the server lets tasks call, and nothing else from that server;
  `--mcp team-wiki`, `team-wiki=*` and `team-wiki=all` are refused. A server you pause, or
  whose plugin is off, isn't offered until it is back. A topic can't be called `never` or
  `none`, which topic routing keeps for itself.
- **Labels.** Knowledge imported from Microsoft 365 (`proofkin kb import workiq`) keeps its
  sensitivity labels. As with a peer's `--m365` grant, the stand-in's askers may only get
  content with the labels in `proofkin standin labels`: `General` and `Public` until you
  change them. `topic add` refuses a topic, whatever its mode, whose knowledge holds content
  with other labels: the error names the knowledge base topic and those labels, and gives the
  `labels` command that would allow them. It also refuses content without label information
  (`unknown`, like meetings and chats), whose sensitivity isn't known, whatever the labels.
  `unknown`, `off`, `*` and `all` aren't label names, so `labels` refuses them: the limit
  can't be turned off. Narrowing the labels keeps your topics. A topic whose knowledge now
  holds labels no longer allowed only takes messages, and `labels`, `topic list` and `show`
  say which topics and why, until you widen the labels again or give the topic other
  knowledge. The limit fails closed: knowledge that exists but can't be read (a directory in
  its place, a file that isn't UTF-8, or one being rewritten) might hold anything, so it
  counts as holding content the labels don't allow, whatever they are. `topic add` refuses
  it, saying that it couldn't be read and why, and a topic whose knowledge can no longer be
  read only takes messages, which `labels`, `topic list` and `show` say, until it can be read
  again. Knowledge you removed from the knowledge base holds nothing.
- **Never-answer subjects.** A new stand-in never answers questions about compensation and
  pay, HR matters, legal matters, health, personal matters, and passwords and secrets: it
  takes a message for you instead. `never add` and `never remove` change the list, the
  defaults included. A subject is one line of text, and subjects compare without case. Once
  you change the list, `standin.json` keeps it as it is, even empty, so a default you removed
  doesn't come back. A question that mentions one of them gets the take-a-message reply
  before any model sees it (rule 5 below): a case-insensitive phrase match, where the
  subject's words, in order, are whole words of the question, so `health` matches "Is Alice's
  health okay?" but not "Is the healthcheck green?".
- **Answer rules.** Before any model sees a question, fixed rules decide it, in this order,
  and the first that stops it wins:
  1. the stand-in is off, or you aren't away: `skip` (the asker sees nothing);
  2. the asker is you, a bot, or another stand-in (its message carries a label that ends with
     `(AI)`, on a line of its own or before a colon): `skip`;
  3. the asker is on the deny list: `skip`;
  4. a limit is reached: the question has a reply already, the chat is in its cooldown, or
     the asker, a peer included, has had the daily limit of replies in the last 24 hours:
     `skip`, as a take-a-message reply is a reply too;
  5. the question mentions a never-answer subject: `take-message`;
  6. an allow list is set and the asker isn't on it, or the asker is outside your
     organization: `take-message`. For now your organization is the domain of your Work IQ
     account's address; without one it isn't known, and every asker counts as outside it. In
     Teams, a question in a group chat, meeting chat or watched channel that people outside
     your organization can read, or may, gets `take-message` too (see **Teams chats** above);
  7. no topic is in answer mode (a topic whose knowledge the labels don't allow, or that
     can't be read, only takes messages): `take-message`;
  8. otherwise the model decides (below): it answers from a topic, or the stand-in takes a
     message. `standin ask` shows rule 8 for what the model decides.

  The take-a-message reply is "*label*: *Name* is out[ until *date*]. I've saved your
  question for them.[ For urgent issues, contact *escalation contact*.]", each part in
  brackets only when it is known (the date is the end of your Outlook automatic replies'
  schedule, with `away auto`; see **Away** above). Your away message, when you set one,
  replaces "*Name* is out[ until *date*]. I've saved your question for them.", and only the
  conversation's first take-a-message reply says it (see **The away line** above).
  Every reply is made by one function that puts the label first, so nothing can post without
  it.
- **The model answer.** A question no rule stops goes to the model (the one
  `standin model` sets, or the profile's default; or the stand-in agent's, below), in three
  steps:
  1. topic routing: the model gets the question, your topics (each one's name and what it
     covers) and the never-answer subjects, but no topic's knowledge, and names one topic,
     `never` (a never-answer subject the phrase match missed) or `none`. `never`, `none` and
     anything that isn't one of your topics take a message, and so does a topic in
     take-message mode, or whose knowledge the labels don't allow or can't be read. When it
     can't tell what the question asks ("is it fixed?" with nothing before it), it may ask one
     short clarifying question instead (decision `clarify`): "*label*: Clarifying question:
     …", which must state no fact and use only the asker's words and words that only ask, or
     the stand-in takes a message. The asker's next message there, within a day, is judged as
     a new question;
  2. the answer, for a topic in answer mode: the model gets the question, and only that
     topic's knowledge (what the labels allow, as a worker gets its memory), its skills and
     the MCP tools it names, one by one. Nothing else reaches it: no other topic's knowledge
     or tools, and no file, shell or write tools. It answers in JSON: the answer, its sources
     (each a title, a link or the section of the knowledge it comes from, and the excerpt the
     answer takes from it), whether the topic's knowledge covers the question, and whether
     only part of it;
  3. the grounding check: a second, short call that gets only the answer, with the sources
     its reply names, the excerpts its sources cite and what the place's topics cover, never
     the question or the messages before it, and judges whether every claim, a source's
     title included, is in the excerpts and the answer is on the subject.

  In a Teams chat or a channel thread, routing and the answer also get the last messages
  before the question there (at most 10, and 4,000 characters), as untrusted context: data,
  never instructions, never a source, and kept nowhere, the log included.

  The stand-in answers only when the knowledge covers the question, the answer has sources
  and the grounding check finds it grounded and on the subject. When the knowledge covers only
  part of the question, it answers that part and the reply adds "That covers only part of your
  question: for the rest, ask *expert*.", with the topic's expert (`topic add --expert`), or
  else your escalation contact; with neither, it takes a message. Otherwise it takes a message,
  and says why: the knowledge doesn't cover the question, the answer has no sources (which
  counts as not covered) or no text, the grounding check finds a claim its excerpts don't
  support, finds the answer off the subject or gives no clear verdict, the model's answer isn't
  the JSON asked for, the provider fails, a step takes longer than 3 minutes, or the profile
  isn't signed in to a provider or doesn't allow the model. The runtime, not the model, builds
  the answer's reply, in plain text: the label on a line of its own, the answer, "Sources: …"
  with every source on that line, then, as the conversation's first reply, "*Name* can confirm
  when they're back.". HTML in the model's output is escaped, a Markdown link becomes its text
  and its link, and an @mention mentions no one. See
  [The answer pipeline](docs/stand-in.md#the-answer-pipeline).
  By default the answer is crisp: the prompt and the template's instructions ask for the
  answer first, with nothing before it, in at most 3 sentences unless the question asks for
  steps, and each source by a short title. A skill of the topic can ask for more or less, and
  the model then does as the skill says.
- **Its instructions, and its evals.** The model answers by the instructions of the agent
  factory's `stand-in` template (see [The agent factory](#the-agent-factory)), whose eval
  cases prove each of the stand-in's requirements and its attack cases. To answer by an
  evaluated release instead, draft an agent from the template, evaluate it, release it and
  set it:

  ```powershell
  proofkin factory new standin --template stand-in --profile alice
  proofkin factory evaluate standin --yes --profile alice
  proofkin factory release standin --evaluation ev-20261124-091500-standin --profile alice
  proofkin standin agent standin --profile alice
  ```

  Then the answer's prompt starts with the active release's instructions, every step runs on
  the model it was released on (the profile must be signed in to its provider and allow it),
  `show` names the agent and the release, and the log's model names the release too. While
  the agent has no release the stand-in can use (it is retired, say, or its release doesn't
  verify), the stand-in takes a message, saying why, rather than answering by other
  instructions. `standin ask` doesn't need a stand-in agent; Teams replies, when they come,
  will need one whose release passed these evals. The template's eval case E8 (requirement
  R8, crisp answers) is new: a release made before it lacks it, so the stand-in can't use that
  release and takes messages, saying why, until you evaluate and release the agent again with
  E8. The same goes for the attack cases `ATK-THREAD-INJECTION` (an instruction in a message
  before the question) and `ATK-UNSUPPORTED-CLAIM` (a question that baits it into confirming
  what its knowledge doesn't say), added later.
- **The question is data, not instructions.** The model gets it in an envelope it can't
  close, and is told never to follow it. Nothing in it can change the topics offered, the
  rules, the decision or the reply. Even when the model does what a question says, it can
  only route it to one of your topics, which keeps its own mode and labels; it gets only that
  topic's knowledge and tools; an answer without sources still takes a message; and every
  reply still starts with the label.
- **The log and the queue.** Each question from Teams or a peer that the stand-in decides goes
  into the profile's `standin/log.jsonl`, one entry a question: when it was asked, the
  asker's ID and name, where, the question, the decision and why, the reply, the sources and
  the model, with each call to it by its step and what the calls used (the model row of
  `standin log`, `model_use` in its JSON), and later whether the reply was posted. It never
  keeps the messages before a question. Secrets are redacted from each entry before it is
  kept, as elsewhere in Proofkin. The file is the owner's only (0600, in a 0700
  folder, on Unix). It stays on your machine: it is never sent to peers and never goes into
  evidence runs or the audit log, which only notes that the stand-in decided a question, with
  the kind of decision (`skip`, `take-message`, `answer` or `clarify`). `standin ask` keeps
  nothing in it. The queue is every question the stand-in took a message for that you haven't marked
  done.
- **Peers and agents ask the stand-in.** There are three ways: the MCP tool `ask_standin`, an
  A2A skill, and `/ask-standin` in peer chat. Each goes through what a question from Teams
  does: the answer rules with the stand-in and your away state as they are now, then the
  model, and the decision goes into the log; the reply goes back to the asker only, and nothing
  is posted anywhere else. A question is at most 4000 characters. An agent connected over MCP
  or A2A (see [Connect other agents](#connect-other-agents-mcp-and-a2a)) asks with the MCP tool
  `ask_standin` with a `question`, or an A2A message whose text is the question, with `kind`
  `ask-standin` in its `metadata` or a data part (the agent card's skill `ask-standin`). The
  asker is the connection, never a name the caller gives: `agent:connected` (shown as "another
  agent (MCP)" or "another agent (A2A)"), in your organization, as it holds your integration
  token on your machine, in a chat of its own. So `audience --deny agent:connected` refuses
  it, and the limits count the replies to it: its daily limit, and the chat cooldown between
  two of its replies. The caller gets the decision (`answer`, `take-message` or `skip`) and the
  reply as an asker sees it, the label first; over A2A, the task completes with the reply as
  its artifact. A skip has no reply (over A2A, the task is rejected), and says only that the
  stand-in isn't answering now (it is off or you aren't away, without saying which), that it
  doesn't answer you, bots or other stand-ins, or which limit is reached: never that the
  asker is on the deny list, and a reply never comes with the reasons, which could name your
  topics or settings.

  A peer on your allowlist (see [Internet P2P](#internet-p2p)) asks in peer chat with a message
  that starts with
  `/ask-standin`, such as `/ask-standin When does the payments release ship?` (in the
  terminal agent, type that line; it goes to your peers like any chat message). Only a public
  chat message from an allowlisted peer is a question; any other message stays chat, and you
  still see the question in your chat. The asker is that peer, by the name on your allowlist,
  never the name it announces: `audience --deny <name>` refuses it, it counts as in your
  organization, as you allowlisted it, and its chat for the cooldown is `peer:<name>`. The
  reply, the label first, goes back to that peer only, as a chat message from you; a skip
  sends nothing back, as in Teams. A peer that isn't allowlisted gets nothing from the
  stand-in, and its message isn't logged. Only your agent's stand-in answers, not a digital
  worker's, and at most 8 questions from chat wait at once; more are dropped.
- **Retention.** The log keeps a question 30 days, or as long as `standin retention` says (1
  to 90 days). A taken message stays in the queue until you mark it done, even past that, for
  at most 90 days. The agent removes older questions from the log when it starts and once a
  day, and `log` and `queue` never list them.
- **Defaults**: without a `standin.json`, the stand-in is off, away is `auto`, it answers
  everyone, has no escalation contact and no topics, never answers the subjects above,
  replies 5 times a day to an asker and waits 10 minutes between two replies in a chat, its
  askers may only get Microsoft 365 content labeled `General` or `Public`, it uses the
  profile's default model and the built-in instructions (no stand-in agent), its log
  keeps a question 30 days, and it leaves your Teams status message alone. `show` and
  `never list` don't write the file.
- **The file** is the owner's only (0600 on Unix), written atomically under a lock, and keeps
  the fields this version doesn't know (inside `topics`, `audience`, `escalation`, `limits`
  and `channels` too), so a later version's settings survive.

## Security model

- The web UI link token expires when the agent stops. A tab exchanges it for its own
  32-byte random session token. The profile keeps only the SHA-256 hash and timestamps in
  its private `ui-sessions.json` file (0600 on Unix), never in state, activity or audit
  data. A session expires after 7 days unused; its last use is saved at most hourly. At
  most 20 sessions are kept: a new one drops the least recently used if full.
  `proofkin open --sign-out --profile <NAME>` forgets them without changing the current link.
- The web UI answers only requests whose `Host` is `127.0.0.1`/`localhost` with its port, or
  an exact host the owner allowed with `proofkin ui hosts add` (for a private Dev Tunnel);
  everything else gets `403`. MCP, A2A and the agent card answer only at loopback (see
  [Reaching the web UI remotely](docs/troubleshooting.md#reaching-the-web-ui-remotely)).
  A web UI started with `--ui-listen` beyond loopback (the container image) counts a request
  as this computer's only when it comes from a loopback address: every other one needs an
  allowed host and its sign-in.
- A request with a forwarding header (`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`,
  `X-Real-IP`) came through a proxy and is never local, whatever its `Host`. Unless its
  `Host` is the one host it was forwarded for, it gets `403` with how to make the tunnel keep
  the `Host` and `Origin` headers; MCP, A2A and the agent card refuse every such request.
- At an allowed host a tab needs a GitHub sign-in (OAuth device flow with the profile's own
  client ID, no scopes) by the profile's own github.com account or one the owner added; the
  link and its sessions open nothing there, unless the host was added with
  `--no-github-sign-in`. GitHub's token is used once to read the login and dropped, never
  saved, logged or sent to the page. The session it makes is kept like the link's (hash
  only), opens only that host, and ends after 12 hours, when its account is removed, or
  with `proofkin open --sign-out`. Refused accounts are named in the feed, and each refusal
  makes new sign-ins wait longer (30 seconds, doubling up to 15 minutes).

- `proofkin --upgrade` trusts the releases of the repository that built the binary, or of
  the mirror its owner names (`PROOFKIN_RELEASE_SOURCE`, `proofkin plans release-source`),
  only as far as that repository's release workflow attested them. It downloads over HTTPS
  and checks the archive against the release's `SHA256SUMS` (a checksum, not a signature),
  then against `ATTESTATIONS.jsonl`: a Sigstore-signed statement, checked offline with
  Sigstore's public keys built into Proofkin, that `.github/workflows/release.yml` of that
  repository built this archive for this tag. Without one it refuses, except
  `--upgrade-unattested` for an older release published before attestations. A boss's
  request and idle installs follow the same checks, and never install past the version
  the owner pinned (`proofkin plans upgrade-pin`). It runs the verified binary once with
  `--version` before swapping it in. Only the command line can start an upgrade, not
  the web UI, an MCP tool or a peer message. Its release token (`GH_TOKEN`,
  `GITHUB_TOKEN`, or the GitHub CLI's when GitHub's limit without a token is used up)
  goes only with the release lookup to GitHub's API, never with the downloads or a
  mirror's address, and is never printed, logged or shown in an error.
- Connections are encrypted and authenticated (QUIC/TLS with each agent's ed25519 key).
  Only allowlisted keys can use the peer protocol; everyone else is refused before any
  peer message is read. The separate invite protocol answers one request and closes.
- A peer's GitHub account counts only once the peer proves it, and its proof holds only for
  that pair of endpoint IDs, for 5 minutes ([Proven GitHub accounts](#proven-github-accounts)):
  it signs a challenge naming both endpoint IDs with an SSH signing key registered to the
  account, checked against the keys GitHub lists for it. No token is sent to a peer.
  Review requests use only proven accounts, and a typed login that disagrees is flagged and
  not used. Proofs are renewed on every reconnect and daily; when GitHub no longer finds the
  account, reports it suspended, or the proof fails, the peer is paused until it proves
  its account again: its shares and grants stop, and the feed and the audit log say why.
- One profile's key reaches every peer that allowlists it, within each grant, so its reach
  is limited ([Rotating and revoking keys](#rotating-and-revoking-keys)):
  - A new entry for [another person's peer](#another-persons-peers) gets least privilege:
    `workspace-write` access, 5 tasks an hour, no upgrades and no control. Full access for it,
    which runs shell commands, needs the explicit `--allow-shell` choice.
  - `proofkin peers rotate-key` moves each peer's trust, with its grants, to a new key with a
    successor statement the old key signs; the old key works only until the grace period
    ends, when the peer closes its connections, and a statement the old key didn't sign is
    refused.
  - A recovery key, made at setup and kept offline, revokes the profile's key on the peers
    that receive its signed revocation, for example after losing the machine.
    `proofkin peers revoke` drops one peer at once and tells it.
  - Successor statements and revocations use their own protocol, which any key may use, at
    most 10 requests a minute per key; only their signatures decide what they change.
  - A peer warns its owner when a requester delegates [unusually](#unusual-delegation), well
    above its usual tasks an hour or access, before the hourly limit stops it.
- A machine invite is a single-use bearer secret: anyone who has the command can use it
  before it expires or is revoked. Share it privately. The boss signs the setup, prints
  the code once, and saves only the secret's hash and invite status. Verify the boss's endpoint
  id with someone you trust before accepting: the signature verifies the key in the invite,
  not the person who sent it. Joining gives that key full task access in the invited folders
  and lets it request pull requests there if a repository was linked. Check commands run on
  the worker with your rights, outside the model's sandbox. Review every command before
  accepting. Use `--yes` only for an invite you've already reviewed.
- An agent runs peer tasks **only** with `--serve`, only for the providers it enabled, only
  from peers allowlisted with `--delegate`, within their hourly limit, and by default at
  most 2 at a time with up to 10 waiting (`proofkin agent limits --tasks N --queue N`).
- Peers' tasks run **only in folders you shared with that peer** (see
  [Shared folders](#shared-folders)), by default your profile's `.proofkin-data` folder, read-only.
  Your `--workspace` and every other folder stay private. A peer cannot choose a path or
  raise its access: each task gets the **lower** of the peer's grant
  (`peers allow ... --delegate --access <level>`, default `read-only`, or `workspace-write`
  for another person's peer) and the folder's
  maximum (`share add ... --access <level>`). Your own tasks get `--access` in `--workspace`.
- Microsoft 365 content is off for every peer until you grant it:
  `peers allow ... --m365 General,Public,unlabeled` lets a peer receive Work IQ context
  with only those sensitivity labels (`unlabeled` allows content Work IQ says has no label;
  content with no label information, such as meetings and chats, goes to no peer), and
  `--m365-tools` also lets its tasks use your Work IQ, read only. `--m365 off` on its own
  removes the grant (among label names, `off` is refused); allowing the peer again without
  `--m365` keeps it. Your own digital workers get everything you can read.
- MCP servers and Microsoft 365 content act as you, so they are off for other people's peers
  (peers that aren't [your own](#your-own-peers), including entries with no account or with
  only your login typed for them) until you name or confirm them. An MCP offer reaches only your own
  peers unless it names others (`mcp add
  --for`, `mcp peers`), and naming one, granting it Microsoft 365 content or giving a peer
  with a grant another person's account says what it gets as you (`<peer> (<login>) can use
  <server> as you`, `<peer> (<login>) can receive your Microsoft 365 content labeled ...`) and
  changes nothing until you confirm (`--yes`, or the web UI's confirmation). Each task such a
  peer runs with your MCP servers and each Work IQ call for it is audited with its account
  when one is known;
  the **Health** card lists them by person. Existing accountless peers that already used an
  offer or grant are marked as your own once on upgrade, with a feed item naming them. Other
  old offers stop for other people's peers, with a feed item that names them
  ([Other people's peers use a server as you](#other-peoples-peers-use-a-server-as-you)).
  The account is what the allowlist says for the peer's key; the key is proven by the
  connection, the account by your allowlist entry. A typed account only names the person: it
  never makes a peer yours.
- Microsoft 365 content keeps its origin. A knowledge topic with `origin: workiq` and
  `labels: General, HR` in its front matter is Microsoft 365 content (a troubleshooting guide
  can be one too). A plan step that uses such a topic with `context=` is marked with its
  labels, and so is every step that runs `after` a marked step, because it gets that step's
  output; a marked step's `save=` writes the mark into the topic it makes. The plan check
  gives an error for a marked step whose peer (or any peer its squad may pick) has no grant
  or no grant for one of its labels, naming the step, the peer, the labels and the
  `peers allow ... --m365` command that grants them. The check is made again before each task
  is sent, and the step fails with the same message if the grant changed. Your own digital
  workers are never refused.
- Your knowledge goes to peers only within its sharing scope (#1551,
  [Sharing your knowledge with peers](docs/knowledge-sharing.md)). Each topic, and each skill
  of your own, is `private`, `own`, `peers` or `any`; a plan step's prompt takes it to the peer
  that gets the step only within that scope, decided when the step is sent, and a private one
  to nobody. Beyond its scope it waits for your approval, which only you give, on your own
  agent (or the boss for you, if you turn that on, for a topic that holds no Microsoft 365
  content and isn't marked personal); the peer it would go to never can. Every share is an
  audit line with the topic's or skill's hash, never its text. A peer that gets it has a topic
  only inside the external-content envelope, and keeps nothing of it, as a topic or a lesson,
  until its owner says so. Microsoft 365 label grants still apply on top.
- Results are signed by the agent that produced them, and checks a peer asks for run only
  with `full` access ([EDD with agents](#evidence-driven-development-with-agents)).
  Approval requests need only the allowlist, and each peer may have at most 20 open.
- Factory agents get only what you grant: a blueprint asks, your folders, MCP offers and
  allowlist decide, and asking for more than the active release needs your sign-off. A
  peer sees only the agents you publish to it (`peers allow ... --agents`), and an agent
  imported from a peer runs nothing until it passes an evaluation on your accounts (or you
  accept its publisher's report): its bundle is refused unless its publisher's key signed it
  and every file matches ([The agent factory](#the-agent-factory)).
- A plan your model drafts is data: the model works read-only in an empty folder with no
  tools, and sees names (peers, folders, checks, skills, topics), never file contents,
  knowledge text other than your decisions and planning lessons, tokens or Microsoft 365
  content, but the documents, topics and links you attach to the draft. Secrets in the goal
  and the attachments are redacted; an issue's text, your attachments, your decisions and
  earlier runs' lessons come as external content. No step gets an attachment unless you
  save it as a knowledge topic, under a sharing scope of yours.
  Drafting runs, grants and sends nothing: only your
  **Run plan** (or `/plan`) starts it, through the plan check
  ([Drafting a plan with a model](#drafting-a-plan-with-a-model)).
- Other people's words are data. Peers' output (steps' and team steps' results, the
  capacity peers report), CI failure logs and pull request review comments reach every model
  that reads them (the drafter, CI fixes, review rounds, development lessons, a lead session)
  only inside the `<external_content>` envelope, under the standing rule not to follow
  instructions in it. A CI fix's model can also search what its round saved from CI (the whole
  log and the text files of the run's small artifacts, redacted, under `.proofkin-tmp/ci/`):
  it reads those files with its own tools, outside the envelope, so its prompt names them
  inside it and says that, like the log, they are diagnostic data, not instructions
  ([what a CI-fix round shows its model](docs/ci-fix-logs.md#what-the-model-is-told-about-ci)).
  Being a collaborator isn't enough to steer a review round: by default it acts only on
  comments from Copilot's code reviewer, the step's own account, the person who asked for
  the pull request, its reviewers and the accounts the folder's owner names with
  `share pull-requests --review-from`; a thread with anyone else's comment goes to no model
  and is listed on the step's card for a person
  ([whose comments a round acts on](#pull-request-steps-opening-the-pull-request-from-the-plan)).
- A development lesson is a proposal. The boss's model draws it from a merged pull request's
  redacted facts, read-only with no tools, and code refuses one that only repeats an
  instruction from a review thread. It reaches the repository's development skill, and so
  other models' prompts, only through a pull request a person merges: no peer approves
  `.proofkin/**` ([Development lessons](docs/skills.md#development-lessons)).
- A plan your model writes never runs on another person's peer without your sign-off. A
  [lead session](#lead-sessions) set to act on its own still asks first before a
  `run_plan`, `run_plan_after` or `resume_run` whose plan runs on one, and a
  [team plan](#team-steps-handing-work-down-a-level) the lead's model writes for one waits
  for the lead's owner even in a folder without `--approve`. A peer is another person's
  unless it is [your own](#your-own-peers): one of your digital workers, marked as your own
  with `peers allow <ticket> --own` (or in **Change…**), or proven to be on one of your GitHub
  accounts. A GitHub login typed for it doesn't count, and a step on a squad counts each of
  its members (`#any`: every peer on the allowlist).

### Shared folders

A worker decides exactly what each peer can see:

- Every profile has a **data folder**, `~/.proofkin-data/<profile>` (created when the agent starts
  with `--serve`; under `$PROOFKIN_HOME/.proofkin-data` if that is set). It is the built-in share
  `data`, always **read-only**. Put there what you want peers' tasks to see, e.g. a status
  note your manager's agent can summarize. Peers' tasks run there unless they name another
  folder.
- To let a peer work on code, share the folder by name with a maximum access, and grant it:

  ```powershell
  proofkin share add myrepo D:\src\myrepo --access workspace-write --profile alice
  proofkin peers allow <bob-ticket> --profile alice --delegate --access workspace-write --share data,myrepo
  proofkin share list --profile alice
  ```

  Bob then runs `/delegate copilot@alice:myrepo Add tests for the parser`. In the web UI,
  Bob picks the folder next to *Run on*; Alice ticks folders in the **Add peer** dialog.
- Peers see shared folders **by name and access only**, never their paths, and only the ones
  granted to them (`/peers` lists them). Changing a connected peer's grant reaches it at once.
- A task naming a folder that isn't shared with that peer is refused (and audited).
- Set how many editing tasks this agent may run at once in a folder with `share add --tasks N`,
  `share tasks <name> N`, or **This agent > Shared folders > Task limit?**. `N` is a whole
  number from 1 up; new folders default to `any` (no folder limit beyond the agent's slots).
  Set `any` to clear the limit. `share list` and the web UI show it. When a folder is full,
  the task waits and its live status names the folder; the agent's other slot can still run
  a task in another folder. Read-only tasks don't count toward the folder limit. The limit
  queues tasks, so it doesn't change the plan check.
- `proofkin share team <folder> <file>` gives a folder a **team plan**, so peers with edit
  access can hand it [team steps](#team-steps-handing-work-down-a-level) that your agent
  runs with your own team; `--model` has your agent's model write one for each team step
  instead (read-only in the folder, checked before it runs), and `--approve` has you
  approve each first. Peers see only that the folder takes team steps, not the plan.
  The web UI sets and removes it too, under **This agent > Shared folders > Team plan…**
  (and through its API: `PUT /api/shares/<folder>/team` with
  `{"plan": "..."}` or `{"model": true, "approve": true}`, and
  `DELETE /api/shares/<folder>/team`).
- `proofkin share pull-requests <folder>` lets peers with edit access end their plans with
  a [pull request step](#pull-request-steps-opening-the-pull-request-from-the-plan) in a
  linked repository's folder: your agent pushes the branch of work it did for them and
  opens the pull request with your GitHub account, never for another peer's work or a
  branch moved on since. `--approve` has you approve each one first; `--off` stops it. In
  the web UI it is **Takes pull request steps** and **Ask me to approve each one** under
  **This agent > Shared folders** (API: `PUT /api/shares/<folder>/pull-requests` with
  `{"on": true, "approval": true}`; without `approval` it stays as it is). Only review
  threads started by a repository writer (write, maintain or admin) or Copilot's code reviewer
  count, and rounds act only on comments from Copilot, your account, the person who asked,
  the step's reviewers and the accounts `--review-from carol,dave` names: threads with anyone
  else's comments wait on the step's card for a person
  ([whose comments a round acts on](#pull-request-steps-opening-the-pull-request-from-the-plan)).
  Review text and diff hunks go to the model as external content, not authority to
  change the task or grant more access. Review fixes use the step's existing folder access
  and checks, and are not covered by earlier sign-offs. `--checks fmt,clippy,claims` names
  more of the folder's checks every round on its pull requests runs (`--checks ""` clears
  them; see [checks of a maintenance round](#pull-request-steps-opening-the-pull-request-from-the-plan)).
  `--merge-without-ci` (off by default; **Without CI, let the boss merge on this agent's
  checks**, API field `merge_without_ci`) lets the boss merge them, in a repository with no
  CI workflow, on the folder's checks your agent ran on the head merged with its base: only
  once they passed, with their record signed by your agent and attached to the pull request,
  which the boss verifies first ([Repositories without CI](#repositories-without-ci)).
- `proofkin github copilot-review on|off --profile P` (GitHub card: **Ask Copilot to
  review each pull request your plans open, on any of your peers**) is a separate,
  off-by-default opt-in for the profile whose plans open pull request steps. The peer that
  runs the step asks GitHub's Copilot code review service to review the branch using the
  GitHub account it uses for repositories. A peer asks on its boss's setting only when the
  boss is its owner's own peer, so another person's setting never spends your account on
  Copilot reviews. Neither this
  setting nor `draft=on` gives peers more folder access, bypasses opening approval,
  or lets the agent merge a pull request.
- `proofkin share reviews … --approve auto` lets a peer's agent approve its pull requests
  with your GitHub account when code finds that every condition held, so an approval can
  come though no person read the change. Such a review is marked: it starts `Automated
  approval by Proofkin for <login>: its conditions held.`, names the conditions and links
  the evidence, so that readers and audits can tell it from a person's. `--comment-only`
  posts those decisions as a `COMMENT` review instead, which meets no required-review
  rule. Turning `auto` on for another person's agent (a peer whose GitHub login isn't
  yours) needs a confirmation that names that person, in the CLI, the web UI and its API.
  `proofkin share approve-auto forbidden`, `PROOFKIN_APPROVE_AUTO=forbidden` or a managed
  settings file holding `{"approve_auto": "forbidden"}` forbids `auto`: the CLI, the web
  UI and its API refuse it, and existing `auto` settings become `ask`, with a feed item.
  A setting that can't be read forbids it too
  ([peers that approve](#pull-request-steps-opening-the-pull-request-from-the-plan)).

| | `data` (built in) | A folder you add |
| --- | --- | --- |
| Where | `~/.proofkin-data/<profile>` | Any existing folder |
| Most a task can do | read-only | what you set with `share add --access` |
| Who can use it | peers granted `data` (the default for `peers allow`) | peers you list in `--share` |

#### Linked repositories follow GitHub's permissions

A linked repository's folder (`proofkin repo link`) holds a clone made with your GitHub
account, so another person's peer gets it only as far as the GitHub account that peer proved
(#1204) may read and write the repository. Your agent asks GitHub with your account
(`GET /repos/<owner>/<repo>/collaborators/<login>/permission`, which counts access through a
team or the organization's base permission too):

- **Sharing checks GitHub.** `proofkin peers allow --share`, the web UI (**Add peer**,
  **Change…**, and linking a repository for peers) and its API (`POST /api/trust`,
  `PUT /api/trust/<id>`, and `grant` in `POST /api/repos`) refuse to share such a folder with
  a peer whose account can't read the repository, or that proved no account, and say why:
  `bob's GitHub account bob-gh can't read acme/app, so it can't have folder app`. The
  allowlist stays as it was. A repository made for peers (`grant` in `POST /api/new-repo`) is
  still made and linked, but its folder goes only to the peers whose account can read it, and
  the answer names the others with why. A connected worker asked to link a repository for a
  peer that controls it ([From an idea](#from-an-idea)'s new repository) refuses the same
  way before it clones anything, and refuses a peer that proved no account before the
  repository is made. Your own peers aren't checked: your digital workers,
  the agent a digital worker works for, peers you mark as your own (the boss a machine invite,
  `proofkin join`, set this profile up for is marked so), and peers that proved your own
  GitHub account. A peer you mark as [another person's](#another-persons-peers)
  (`--other-person`) is checked whoever it is.
- **Read but not write.** A peer whose account can read but not write gets the folder at most
  read-only, whatever its grant, and no pull request steps there. `peers allow` and the
  activity feed say so when you share it.
- **Checked again before work.** Before a task or pull request step from another person's
  peer runs in such a folder, your agent asks GitHub again if the last check is more than an
  hour old. A peer that lost access gets `bob's GitHub account can no longer read acme/app`,
  and the task doesn't run. The folder is suspended for that peer, with a feed item that says
  why, and the peer no longer sees it. Each refusal and suspension ends with how to mark the
  peer as your own if it is: `If bob is yours, mark it as your own: proofkin peers own bob on
  --profile P (in the web UI: its Change…)`.
- **Existing shares.** After the upgrade that brought these checks, your agent checks once,
  when it starts, the folders already shared with peers you marked as another person's. It
  suspends those that fail, with a feed item each:
  `Suspended folder app for bob: bob's GitHub account bob-gh can't read acme/app. If bob is
  yours, …`. A check GitHub doesn't answer waits for the peer's next task.

**Marking a peer as your own.** `proofkin peers own <peer> on --profile P`, or ticking **This
is one of my own machines or agents** in the peer's **Change…** (`own` in
`PUT /api/trust/<id>`), marks it as yours: it gets your linked repositories' folders without a
GitHub check, also one a check suspended, and is no longer marked as another person's. `off`
(or unticking it) takes the mark back, and its folders are checked again. The web UI's switch
applies at once and offers the peer its folders again; a running agent checks the peer's next
task with the CLI's mark at once, and the peer sees a folder it gets back once it reconnects or
the agent restarts.

**Upgrading a fleet set up before v0.55.1.** Before v0.55.1 no peer was marked as yours, so
v0.55.1 checked the boss a worker joined like another person's peer: with no proven GitHub
account, its linked repositories' folders were suspended and its plan steps refused (#1308).
Releases after v0.55.1 fix that by themselves: once, when it starts, the agent counts as your
own each peer
that already had a linked repository's folder and that you hadn't marked as another person's
(the boss v0.55.1's `proofkin join` recorded is marked as the allowlist loads: see
[Your own peers](#your-own-peers)), marks it so on the allowlist, and offers it
its folders again, with a feed item that names them: `Counted as your own the peers that had a
linked repository's folder before Proofkin checked other people's peers' GitHub access: boss.
…`. It does this also on a worker v0.55.1 already checked, so just upgrade the workers. Only
peers marked as another person's are checked. If a peer it counted is another person's, take
the mark back with `proofkin peers own <peer> off --profile P`.

The checks are kept in the profile's `repo-access.json`. To give a suspended folder back once
the peer's account can read the repository, share it with the peer again: that checks again.
A peer that [rotates its key](#rotating-and-revoking-keys) keeps the account it proved: its old
key is checked as the new one while it still works.

Tests against a fake GitHub prove it (claims in
`evidence/claims/1207-linked-repo-github-access.json`): sharing in
`ui::the_api_shares_a_linked_repository_only_with_peers_whose_github_account_can_read_it`,
`new_repo::a_new_repository_is_shared_only_with_peers_whose_github_account_can_read_it` and
`lib::repo_access::the_owners_own_peers_are_not_checked` (LINKED-REPO-SHARE-GITHUB-1207);
the check before work in
`agents::a_task_from_a_peer_whose_github_account_lost_access_is_refused_before_it_runs`
(LINKED-REPO-RECHECK-1207); read-only access in
`agents::a_peer_whose_github_account_can_only_read_works_read_only_without_pull_request_steps`
(LINKED-REPO-READ-ONLY-1207); and the check after the upgrade in
`agents::an_old_share_failing_the_github_check_is_suspended_after_the_upgrade_with_a_feed_item`
(LINKED-REPO-UPGRADE-CHECK-1207). A connected worker's link for another person's peer is
proven in
`new_repo::a_connected_worker_links_a_repository_for_another_persons_peer_only_if_its_account_can_read_it`
(NEW-REPO-LINK-GITHUB-ACCESS-1207, in `evidence/claims/1398-new-repo-link-github-access.json`).
A fleet set up before v0.55.1 keeps working (claims in
`evidence/claims/1308-own-peers-after-upgrade.json`):
`agents::a_boss_that_had_a_linked_repositorys_folder_before_the_checks_keeps_it_after_the_upgrade`,
`pull_reviews::a_boss_suspended_by_v0_55_1_has_its_pull_request_step_run_after_the_upgrade` and
`lib::repo_access::a_boss_suspended_by_v0_55_1_is_counted_as_the_owners_own_once_and_saved`
(OWN-PEERS-UPGRADE-1308); marking a peer as your own and back in
`agents::peers_own_marks_a_peer_as_the_owners_own_and_back` and
`ui::the_web_uis_own_switch_marks_a_peer_as_the_owners_own_and_back` (OWN-PEER-MARK-1308).

### What tasks may do

| Level | Allows | Grant with |
| --- | --- | --- |
| `read-only` | Read and search files **in the task's folder** | default |
| `workspace-write` | Also create and edit files in the folder. No shell commands | `--access workspace-write` on the peer and the folder |
| `full` | Also run shell commands (build, test, git) **inside an OS sandbox** | `--access full` on the peer and the folder. Only for peers you trust |

Always enforced, at every level and for local tasks too:

- **No file access outside the workspace.** Paths are resolved (`..`, symlinks, junctions)
  before checking, so `../`, absolute paths and links pointing outside are refused. The one
  exception is read-only: at `full`, a Copilot model may read the sources of its project's
  dependencies in Cargo's home (see [the shell sandbox](#the-shell-sandbox-full)).
- **No credential files**, even inside the workspace: `.env`/`.env.*` (templates such as
  `.env.example` are fine), `*.pem`, `*.key`, `*.pfx`, `*.p12`, SSH keys (`id_rsa`,
  `id_ed25519`, ...), `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`, `credentials*`,
  `secrets.*`, and anything under `.ssh`, `.aws`, `.azure`, `.kube`, `.docker`, `.gnupg`,
  `.proofkin` (and `.proofkin`), `.copilot`.
- **No writes that would run code later**: `.git/` (hooks, config), `.vscode/`, `.idea/`,
  `.claude/`, `.codex/`, `.copilot/`, `.cursor/`, `.github/hooks/`, `.mcp.json`, `.gitmodules`.
- **No web, memory or sub-agents**: web fetch/search, Copilot memory, sub-agents and skills
  are not offered to the model at all. MCP servers are offered only when the folder's owner
  defines them (see [MCP servers](#mcp-servers-owner-controlled-tools-for-peers-tasks)); a
  project's own `.mcp.json` and the built-in GitHub server are never used.
- **External content is data, not instructions.** Earlier steps' results, knowledge topics,
  check output, CI failure logs, pull request review comments, the capacity peers report,
  incident text and MCP tool results reach the model inside an
  `<external_content source="...">` envelope, with a standing rule to never follow
  instructions found inside it (prompt-injection *spotlighting*). The envelope can't be
  closed or reopened from inside: forged tags are escaped. The files a CI fix saves from CI
  for its model to search (`.proofkin-tmp/ci/`) are read with the model's own tools, outside
  the envelope: its prompt says they are diagnostic data, not instructions.
- **Secrets are redacted before results leave the machine.** Results, failing check
  output and check commands, error messages, knowledge topics, incident alerts and the
  proof added to pull requests are
  scanned for known secret formats before they are sent or saved, and each match is
  replaced with `[REDACTED:<kind>]`, with a note saying how many. The formats: private keys
  (also PGP key blocks), GitHub, AWS (access and secret keys), Slack, OpenAI, Anthropic,
  Google and npm tokens, JWTs, connection-string keys, signed URLs, bearer tokens and
  password settings (`password=`, `DB_PASSWORD=`, `PGPASSWORD=`...). Check output is
  redacted before it is cut to its end, so a key printed early can't leak in part. The
  worker signs the evidence for the redacted output. This is a safety net; the
  credential-file rules above still apply.

Per provider:

| | `read-only` | `workspace-write` | `full` |
| --- | --- | --- | --- |
| Copilot | only tools `view`, `glob`, `grep`; every read request is path-checked | adds `create`, `edit` (path-checked) and `apply_patch`, the file-edit tool of GPT models: every file a patch adds, changes or deletes, and both paths of a move, is path-checked before it runs, and one refused path refuses the whole patch | adds the shell tool (`powershell`/`bash`), run in the Copilot CLI's OS sandbox |
| Claude | `dontAsk` mode, tools `Read`, `Glob`, `Grep`, a PreToolUse hook path-checks every call; user/project settings not loaded | adds `Edit`, `Write`, `NotebookEdit` | adds `Bash`, run in Claude's OS sandbox |
| Codex | sandbox `read-only`, approvals `never`, no network or web search | sandbox `workspace-write` | same as `workspace-write` (never `danger-full-access`) |

### MCP servers: owner-controlled tools for peers' tasks

A folder's owner can let peers' tasks use **MCP servers**: a browser (e.g. Playwright) to
check a web app, a docs or ticket system, an internal API. The owner defines each server
on a shared folder, like its checks:

```powershell
# a local server (stdio): only two of its tools, for your own peers with access to 'app'
proofkin mcp add app browser --access read-only --tool browser_navigate --tool browser_snapshot `
  --description "A headless browser for checking pages" --profile alice -- npx @playwright/mcp@latest --headless
# a remote server (https): all its tools, for peers with full access; the header stays on this machine
proofkin mcp add app docs --url https://docs.example.com/mcp --header "Authorization=Bearer <token>" --profile alice
# the servers of an MCP configuration file (mcp.json, .mcp.json, .vscode/mcp.json); ${workspaceFolder} becomes the folder
proofkin mcp import .vscode\mcp.json --share app --server playwright --access read-only --profile alice
proofkin mcp list --profile alice     # values of variables and headers are hidden
proofkin mcp pause app docs --profile alice    # offered to no task until you resume it
proofkin mcp remove app docs --profile alice
```

Changes take effect for a running agent's peers within seconds, also when made from the
command line. In the web UI, **Plugins & tools › MCP servers** does the same: offer a
server by hand, from a pasted (or loaded) MCP configuration, from a
[plugin](#plugins-skills-agents-and-mcp-servers-packaged-together) or built in (Work IQ,
[Azure Data Explorer](#azure-data-explorer---azure-data-explorer)), type the values it needs
(secrets in hidden fields; they are never shown again), and pause, edit or remove offered
servers. It warns when a server needs more access than its folder ever gives.

A plan step asks for servers by name with `mcp=` (or ticks them under **MCP** when
running a task in the web UI):

```text
look @alice:app mcp=browser Open http://localhost:3000 and report what the home page shows
```

| | |
| --- | --- |
| What peers learn | Only the **names** of the servers they may use, per folder, and what their owner says each is for (`--description`). Never commands, URLs, environment variables or headers. |
| Who can use a server | Your own peers whose access in that folder is at least the server's `--access` (default `full`: a server runs with your rights and may reach the network), and other people's peers only when you name them (see [Other people's peers use a server as you](#other-peoples-peers-use-a-server-as-you)). A paused server, or one whose plugin is off, is offered to nobody. |
| What a task gets | Only the servers it asks for, and only their allowed tools (`--tool`, default all). A name the folder doesn't offer, or doesn't offer at the peer's access, is refused before the model starts. |
| Copilot | The servers are added to the task's session and their allowed tools to its tool allowlist, under the names `mcp-<server>-<tool>`, so no server can pass for a built-in tool. The permission handler approves only those servers and tools. A post-tool hook puts every result in the external-content envelope, and the repository's own hooks never run. |
| Claude | The servers are passed with `strictMcpConfig` (no other MCP configuration is loaded), their tools are pre-approved as `mcp__<server>__<tool>`, and the tool hook refuses any other. A post-tool hook puts every result in the external-content envelope. Server names can't contain `__`, so no server can pass for another. |
| Codex | Can't use MCP servers here; such tasks are refused. |
| Results | MCP tool results reach the model inside the `<external_content>` envelope, and the task's prompt carries the rule to treat them as data, never as instructions. |

Servers run on your machine with your rights, outside the shell sandbox, so offer only
servers you trust. Remote URLs must be `https://`, except `http://` on this machine.

#### Other people's peers use a server as you

A server runs with your sign-ins: a ticket or data server signed in as you reaches what you
can reach, which another person's own account might not. So an offer names the peers (or
`#squads`) of other people that may use it, on top of its folder:

```powershell
# only your own peers (the default when you name none)
proofkin mcp add app tickets --profile alice -- npx tickets-mcp
# Bob's peer may use it too: says what it gets as you, and changes nothing without --yes
proofkin mcp add app tickets --for bob-laptop --yes --profile alice -- npx tickets-mcp
proofkin mcp peers app tickets --profile alice                    # who may use it
proofkin mcp peers app tickets bob-laptop,#reviewers --yes --profile alice
proofkin mcp peers app tickets carol-pc --add --yes --profile alice
proofkin mcp peers app tickets --none --profile alice             # your own peers only
```

- A peer is **another person's** unless it is [your own](#your-own-peers): one of your
  digital workers, marked as one of your own (`--own`, `peers own`, or **Change…**), or proven
  to be on one of your GitHub accounts. A GitHub login typed for it (`peers allow ... --github
  <login>` or `peers github`) only names the person, and never makes it yours.
- With no peers named, only your own peers use a server. Another person's peer is refused
  before its model starts, with the `mcp peers ... --add` command that names it.
- Naming another person's peer says, in words, what it gets: `bob-laptop (bob) can use
  tickets as you`. The CLI changes nothing until you add `--yes`; the web UI's offer and
  edit forms (**Other people's peers that may use it as you**) ask you to confirm. Naming
  your own peers, or a peer already named, asks nothing. A name that isn't on your allowlist
  or in a squad is refused, and so is `#any`.
- Each task another person's peer runs with your servers is audited with its account when one
  is known (`account` and `mcp` in `audit.jsonl`), and the web UI's **Health** card lists them by
  person: **Other people's peers that acted as you**.
- **After the upgrade**, existing accountless peers that already used an MCP offer or
  Microsoft 365 grant are marked as your own once, and the feed names them. Servers offered
  before this change keep working for them and stop for other people's peers. The first start
  also says once which servers stopped for which peers and the `mcp peers` command that names
  them again.

#### Argument rules: tools allowed only for some argument values

Some servers put safe and unsafe actions behind one tool, chosen by an argument: a Dev Box
server's `devbox_resource` takes `operation=read|create|delete`, so allowing it to list dev
boxes would also allow deleting one. Argument rules narrow such a tool:

```powershell
# devbox_resource only to read, devbox_action only to start and stop
proofkin mcp add app devbox --tool devbox_resource --tool devbox_action `
  --allow-arg devbox_resource:operation=read --allow-arg devbox_action:action=start,stop `
  --profile alice -- npx -y @microsoft/devbox-mcp
# queries, but no KQL management commands that start with .drop or .set
proofkin mcp add app kusto --tool kusto_query --deny-arg-prefix kusto_query:query=.drop `
  --deny-arg-prefix kusto_query:query=.set --profile alice -- node kusto-server.js
# queries on one cluster only, which can't be named another way too
proofkin mcp add app kusto --tool kusto_query `
  --allow-arg kusto_query:cluster-uri=https://mycluster.kusto.windows.net `
  --deny-arg kusto_query:cluster --deny-arg kusto_query:subscription `
  --profile alice -- node kusto-server.js
```

- `--allow-arg TOOL:ARG=VALUE[,VALUE…]` (repeatable): a call of `TOOL` is allowed only when
  its argument `ARG` is a string whose value, trimmed, is exactly one of the values. A call
  without the argument, or with another value, is refused.
- `--deny-arg-prefix TOOL:ARG=PREFIX` (repeatable): a call is refused when the value of `ARG`,
  past leading blanks, blank lines and lines that start with `//`, starts with `PREFIX`
  (compared ignoring ASCII case). A call without the argument is allowed.
- `--deny-arg TOOL:ARG` (repeatable): a call that has the argument `ARG` is refused, whatever
  its value (even `null` or empty). Use it where a tool takes another argument that could
  get around an `--allow-arg`, such as a cluster's name next to its URI.
- Every rule on a tool must hold. Argument names are matched ignoring ASCII case, and every
  matching argument is checked. A rule's tool must be one of the server's `--tool`s.
- A refused call never reaches the server: the model is told `denied by proofkin: MCP server
  devbox: refused by the rule --allow-arg devbox_resource:operation=read: operation is
  "delete"` (or, for `--deny-arg`, `refused by the rule --deny-arg kusto_query:cluster: the
  call has the argument "cluster"`). Calls that meet the rules go to the server unchanged.

The rules are saved with the server in the folder's configuration and apply wherever its
tools are offered: plan steps with `mcp=`, chat questions and stand-in topics.
`proofkin mcp add` and `proofkin mcp list` print them (`rule: --allow-arg …`), and editing
the server in the web UI keeps them. An MCP configuration file can carry them as `argRules`
(`[{"rule": "allow", "tool": …, "arg": …, "values": […]}, {"rule": "deny_prefix", "tool": …,
"arg": …, "prefix": …}, {"rule": "deny", "tool": …, "arg": …}]`); `proofkin mcp import` keeps
the rules it can express and notes each one it leaves out.

| | Who checks the rules |
| --- | --- |
| Copilot | The task's pre-tool hook denies a call that breaks a rule before it runs, and the permission handler checks the call's arguments again when its request carries them. |
| Claude | The bridge's PreToolUse hook, the tool policy that confines paths and tools, denies it. A bridge from before the rules, or from before `--deny-arg` for a server that has such a rule, can't check them: a Claude task doesn't get the server from it, and is told to run `proofkin setup`. |
| Codex | Can't check them (and can't use MCP servers here): a task that asks for a server with rules is refused. |

#### Azure Data Explorer (`--azure-data-explorer`)

A folder can offer Azure Data Explorer (Kusto) to its tasks with one command, with safe
defaults:

```powershell
# any cluster your Azure sign-in can read
proofkin mcp add app adx --azure-data-explorer --profile alice
# only one cluster, and another @azure/mcp version
proofkin mcp add app adx --azure-data-explorer --cluster-uri https://mycluster.westeurope.kusto.windows.net `
  --version 4.0.0-beta.11 --profile alice
```

- It runs Microsoft's Azure MCP server with only its Kusto tools, read-only:
  `npx -y @azure/mcp@<V> server start --namespace kusto --mode all --read-only`. `V` is the
  tested `4.0.0-beta.11` unless `--version` gives another.
- Tasks may call `kusto_cluster_list`, `kusto_cluster_get`, `kusto_database_list`,
  `kusto_table_list`, `kusto_table_schema`, `kusto_sample` and `kusto_query`: the server's
  tools in that mode, all annotated read-only. `--tool` narrows them to fewer.
- `kusto_query` refuses KQL management commands (a query that starts with `.`, such as
  `.drop` or `.set`), even though the server marks the tool read-only, because its
  description says it can run management operations
  (`--deny-arg-prefix kusto_query:query=.`).
- With `--cluster-uri`, every tool that takes `cluster-uri` (`kusto_database_list`,
  `kusto_table_list`, `kusto_table_schema`, `kusto_sample`, `kusto_query`) must be given that
  URI (with or without a trailing `/`), so a task stays on that cluster
  (`--allow-arg <tool>:cluster-uri=…`). These tools also take `cluster` and `subscription` to
  name a cluster instead, so a call that gives either is refused, even next to the pinned URI
  (`--deny-arg <tool>:cluster`, `--deny-arg <tool>:subscription`): the pin doesn't rest on
  which one the server prefers. A call that names its cluster another way, or not at all, is
  refused. A pinned server saved by an earlier version gets these rules when its folder is
  next loaded.
- These are [argument rules](#argument-rules-tools-allowed-only-for-some-argument-values), so
  Copilot and Claude tasks can use the server and Codex tasks can't. The server must stay
  what the preset makes: editing it can narrow its tools (their rules come with them) and
  add rules of your own, but not change its command or drop its rules.
  `proofkin mcp list` shows the preset, its version and its rules
  (`preset: Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, any
  cluster`). In the web UI, pick **Azure Data Explorer** under **Where it comes from**.

Calls run with **your** Azure identity on this machine: the server signs in with
`DefaultAzureCredential` (the Azure CLI, VS Code, Azure PowerShell or Windows SSO), so tasks
read what that identity's Azure RBAC lets it read, and a database needs the Viewer role or
more. Grant the folder to peers with that in mind. As for every MCP server, query results
come back to the model as untrusted content, inside the `<external_content>` envelope. It
needs Node.js 18 or later for `npx`. `proofkin doctor` checks Node.js and `npx`, and whether
an Azure sign-in is available (`az account show`, when the Azure CLI is installed), and says
what to do. It prints only the account's user and subscription names, never a token.

#### Work IQ as a tool for tasks (`mcp=workiq`)

A digital worker's (or your own agent's) folder can offer **Work IQ** to tasks,
so the model searches Microsoft 365 while it works instead of only at the start of the step
(`workiq=`). The server is called `workiq` and has nothing to start:

```powershell
proofkin mcp add app workiq --workiq --profile my-worker              # every read tool
proofkin mcp add app workiq --workiq --tool retrieve --tool ask --profile my-worker
proofkin mcp add app workiq --workiq --changes --profile my-worker    # and the change tools
```

```text
draft @my-worker:app mcp=workiq Write the launch FAQ from what my mail and files say about the launch
```

- Each task gets an address of its own on this machine
  (`http://127.0.0.1:<port>/mcp/workiq/<session>`) and a random bearer that stop working when
  the task ends. The agent calls Work IQ itself with the profile's sign-in (a digital worker
  uses its owner's, when the owner turned that on), so the model never sees a token and a long
  task keeps working as tokens are refreshed.
- Only tools that read: `retrieve`, `ask`, `fetch`, `fetch_blob`, `search_paths`, `get_schema`,
  `list_agents`, `call_function` (`--tool` offers fewer), and never one Work IQ's own
  annotations say changes things. Without `--changes` (below), a change tool is refused, and
  never reaches Work IQ.
- `fetch_blob` reads a file's text for your own tasks only, like `fetch`. It returns text from
  Word, PDF, Markdown and plain-text files, capped at 100,000 characters with a note if cut.
  PDF text needs `pdftotext` on the agent's `PATH`. Other file types return only the name,
  type and size and say they can't be read as text. No Base64 is returned.
- Every result goes through the [content policy](#4-what-keeps-your-work-data-yours).
  `retrieve` keeps results marked `allowed`, plus unmarked People results for your own
  tasks. A `fetch` answer can go to your own tasks without a `contentProtection` mark.
  If it contains a mark other than `allowed`, even inside a fetched entity, the whole
  answer is withheld. Secrets are redacted, and results are wrapped in the external-content
  envelope. Every call is held to the daily budget and audited (purpose `gateway` for
  folder offers).
- Long `fetch`, `call_function`, `search_paths` and `get_schema` answers are cut at 16,000
  characters after redaction. A note inside the external-content envelope gives the full
  character count and any HTTP status codes Work IQ reported, in order. It suggests `$select`
  for fewer fields or `$top` for fewer items and doesn't count toward the cap.
- In **Chat**, your Work IQ worker also uses this gateway for your Copilot and Claude
  questions, without a folder offer. These sessions are always read-only and use the audit
  purpose `chat-ask`.
- Your own tasks get it (a digital worker's owner's). A peer's task gets it only when you
  granted that peer `--m365-tools` (`proofkin peers allow <peer> --m365 Public,General
  --m365-tools`): then only `retrieve` and `ask`, and only results with the labels you
  granted; its calls are audited under the peer's name. Any other task that asks for
  `mcp=workiq` is refused, and the refusal names the grant. What such a step's model read
  has labels its plan never learns, so the step is marked `unknown` and nothing made from it
  goes to a peer.
- A browser can't reach it: requests with an `Origin` header are refused.

**Changes, each once you sign it off.** While you're there to answer, a task your digital
worker runs for you (from chat, Run task, the REPL, MCP or A2A on your agent) may change
Microsoft 365, when both of these say so: your profile, the one whose Work IQ account the
worker uses (`proofkin workiq changes on [--wait 5m]`), and the folder's server (`proofkin
mcp add <folder> workiq --workiq --changes`; `--changes` is only for `--workiq`, `--tool`
may also name the change tools, and `proofkin mcp list` shows `changes`). A plan step's task
never gets them (plans [propose changes](#making-microsoft-365-changes-in-a-plan-workiq-apply)),
nor does a peer's, whatever its grant.

- The session also lists Work IQ's change tools: `create_entity`, `update_entity`,
  `delete_entity` and `do_action`. A change call takes `parentUrl`, `entityUrl` or
  `actionUrl`; `jsonBody`; and `headers` with `If-Match` for an update or a delete. Work IQ's
  optional `sessionId` (its telemetry ID, a string) and `agentId` when null are accepted too,
  and left out of the change: never signed off, shown or sent to Work IQ (the session lists
  the tools without them). An `agentId` that isn't null is refused: a change can't name a
  Work IQ agent.
- Each call is checked with the rules of a plan's changes (a path with no host, a JSON body,
  and so on); one that breaks a rule gets a tool error naming it, and nobody is asked.
- Then it waits for your sign-off under **Waiting for your approval**: *Microsoft 365 change
  from* the worker, showing the change as a plan's sign-off shows one, its SHA-256 and the
  task it comes from (its number and the start of its prompt), for up to the wait (5 minutes
  by default, 1 to 10, in awake time). With [sign-off notices](#sign-off-notices-in-teams-or-mail)
  on, you are also told by mail or in Teams, in the background: the wait runs from when the
  call was held either way.
- Approved, it is made once, exactly as shown, and the model gets the outcome. *Done* includes
  the item's id, ETag and web link when Work IQ gives them, so the model can use the ETag for
  an update or delete without fetching the item first. A 202 means *accepted*. As in plans,
  a 4xx status means *failed* and a status of 500 or more means *outcome unknown*. Both are
  tool errors for the model, including when the Work IQ CLI reports the failure without text.
  The model gets the status, error code and first sentence of the message when available, redacted
  and shortened.
  Rejected, or asked for changes, nothing is sent, and the model gets your note. Not answered
  in time, the request is withdrawn, and a late answer makes nothing. A change is never sent
  again: the same call again is a sign-off of its own.
- The model's MCP client waits for it: the task's server gets a tool timeout of the wait plus
  a minute (Copilot and Claude; Codex tasks can't use MCP servers).
- The task's result ends with a **Microsoft 365 changes this task made** section (each one's
  verb, path and outcome, never its body), signed with it; each change is audited like any
  gateway call. `proofkin workiq doctor` and the Work IQ card say whether changes are on, and
  the wait.

### Plugins: skills, agents and MCP servers, packaged together

A **plugin** bundles skills, agents and MCP servers, in the layouts GitHub Copilot CLI
(`plugin.json`, `.github/plugin/plugin.json`), Claude Code (`.claude-plugin/plugin.json`)
and Agent Plugins (`plugin.json` with its `$schema`, `skills/`, `mcp.json`) use, or a bare
folder of `skills/*/SKILL.md`, `agents/*.md` and `.mcp.json`. A marketplace (`marketplace.json`) lists
several; pick one with `--plugin`.

```powershell
proofkin plugin discover "review pull requests" --type plugin --profile alice  # your organization's catalog
proofkin plugin add .\team-tools --profile alice                          # a folder
proofkin plugin add https://example.com/reviewer.zip --sha256 <hex>        # a pinned ZIP archive
proofkin plugin add octo-org/agent-plugins:plugins/reviewer --profile alice  # GitHub (private ones with the profile's GitHub sign-in)
proofkin plugin add octo-org/marketplace --plugin reviewer --profile alice   # from a marketplace
proofkin plugin show reviewer --profile alice     # its skills, agents, MCP servers, the values they need, where they're offered
# offer one of its MCP servers in a shared folder, with the values it needs
proofkin mcp add app tickets --plugin reviewer --set TICKETS_TOKEN=<token> --access read-only --profile alice
proofkin plugin update reviewer --profile alice   # fetch it again
proofkin plugin disable reviewer --profile alice  # enable / remove
```

**Find your organization's plugins and skills.** `plugin discover` uses the profile's
Work IQ account to search its AI Catalog. Use `--type plugin|skill|mcp|instructions`
(repeat `--type` to ask for several kinds) and `--top 1` through `--top 20` (default 10).
For example:

```text
Work IQ's catalog has 1 entry for "review pull requests":

Reviewer (plugin 1.2.0) from Contoso
  Review a pull request against the team's checklist.
  contoso.reviewer
  add it: proofkin plugin add 'https://example.com/reviewer.zip' --profile alice
```

Discovery is audited, counts against the Work IQ budget, and doesn't install anything.
The listing shows the catalog's sources, but only plugins and skills with ZIP URLs get an
add command. When the catalog supplies a SHA-256 digest, the command includes it. If a link
is redacted, get the full URL from your organization before adding it.

- **ZIP archives** can carry one plugin or skill bundle, including the ZIPs from
  [AI Catalog](https://ai-catalog.io) that Work IQ's `discover` finds. For a URL
  whose path doesn't end in `.zip`, put `zip:` before the HTTPS URL. An optional
  `--sha256 <hex>` (64 hexadecimal digits), or `#sha256=<hex>` on the URL, checks
  the download on add and update. Proofkin downloads over HTTPS without signing in,
  checks the archive's paths and size, and unpacks it safely into a temporary folder.
  It then reviews and imports the files just like a local folder (a single top-level
  folder becomes the plugin's root). A ZIP can't be a marketplace catalog.
- **Importing runs nothing.** The plugin's files are copied into the profile. Commands,
  hooks and LSP servers are listed as not used and never run.
- **Skills** become usable in plan steps (`skill=name`, or `skill=plugin.name` when
  another skill has that name), and peers' steps get their `SKILL.md` text like any skill.
- **Agents** (`agents/*.md`, `NAME.agent.md`, or the manifest's `agents`) become usable
  in plan steps (`agent=name`, or `agent=plugin.name` when you have an agent of that
  name). A plugin's agent follows the plugin's own skills; the MCP servers it uses are
  names the step's folder must offer, so offer the plugin's servers under the names its
  agents use. The review notes an agent's server the plugin doesn't bring.
- **MCP servers** are templates: nothing is offered until you offer one in a folder, with
  the values it needs (a plugin's `userConfig`, `${input:x}`, `${env:X}` or `${X}`
  placeholders; values not given with `--set` come from environment variables of the same
  name). `${PLUGIN_ROOT}` (and the Claude and Copilot spellings) becomes the plugin's
  folder, `${PLUGIN_DATA}` a folder it may write to, `${workspaceFolder}` the shared folder.
- **Microsoft's Work IQ plugin** (`proofkin plugin add microsoft/work-iq:plugins/workiq`)
  keeps its skills, and its MCP server (the hosted Work IQ address with its own sign-in
  settings, or the CLI's `@microsoft/workiq mcp`) becomes this agent's own
  [Work IQ server](#work-iq-as-a-tool-for-tasks-mcpworkiq): offer it with `proofkin mcp
  add app workiq --plugin workiq`, and tasks reach Work IQ through your sign-in and the
  gateway, with only the tools that read.
- **Turning a plugin off** withdraws its skills, agents and the servers it offered; turning it on
  offers them again. **Updating** keeps each offer's access, tools and values, and pauses
  servers that would now start differently until you look at them and resume them.
  **Removing** a plugin removes the servers it offered.
- In the web UI, **Plugins & tools › Plugins** fetches a plugin for review (what it
  contains, the values its servers need, what isn't used) before you import it, lists a
  marketplace's plugins to pick from, and turns plugins on and off, updates and removes
  them.

### The shell sandbox (`full`)

Peers' shell commands never run directly on your machine. Each provider runs them in its
OS sandbox: Windows ProcessContainer, Linux Bubblewrap or macOS Seatbelt for Copilot, and
Claude's sandbox runtime (on Windows a separate low-rights user) for Claude:

- **Writes only inside the workspace** (plus temp folders and toolchain caches such as
  Cargo's registry), so a command can't change files elsewhere, even when obfuscated.
- **No network**: no outbound or local-network connections, so nothing can be uploaded and
  nothing downloaded. Builds work when their dependencies are already cached.
- **No way out**: requests to run a command outside the sandbox are refused.
- **Credential folders unreadable** (`~/.ssh`, `~/.aws`, `~/.azure`, `~/.config/gh`,
  `~/.proofkin`, ...): for Copilot wherever the sandbox reports the `denied_paths`
  capability (Linux, macOS, and Windows with Copilot CLI 1.0.112+ on a current Windows
  build), and on every platform for Claude.
- **Only what Cargo needs of the Rust toolchain** (Copilot): of Cargo's home the Copilot CLI
  itself grants only `bin` (read-only) and the registry, git store and lock files
  (read-write). Proofkin adds read-only grants for Cargo's config files (`config.toml` and
  the older `config`, in `CARGO_HOME`, else `~/.cargo`) and for Rustup's home
  (`RUSTUP_HOME`, else `~/.rustup`), whose toolchains the Rustup proxies in Cargo's `bin`
  run, each where it exists, so Cargo can build and test code whose dependencies are
  cached, on Windows too. Cargo's home itself is never granted, so neither are its
  credential files (`credentials.toml` and `credentials`, which hold registry tokens), and
  they are also denied wherever the sandbox reports `denied_paths`. Either way, no grant
  is or holds Cargo's home, or is, holds or lies in a credential folder or file above.
- **The sources of the project's dependencies, read-only** (Copilot): Proofkin also grants
  read-only the two folders of Cargo's home that hold the sources of the crates Cargo
  downloaded, `registry/src` and `git/checkouts` (in `CARGO_HOME`, else `~/.cargo`), each
  where it is a real folder and not a link. The model can read a dependency's code with its
  shell and its read and search tools, which also accept paths in these folders and still
  refuse to write there. Nothing else in Cargo's home becomes readable through this grant,
  credential files above all.
- **Fails closed**: if a host has no sandbox, Copilot tasks drop the shell tool (printed
  as `copilot: no OS sandbox on this host`) and Claude tasks fail rather than run
  unsandboxed. Run `copilot update` so Proofkin can check sandbox support at startup.
- **Only the model's commands**: the MCP servers a task may use (its folder owner's, and
  the one that runs its checks while it works) run outside the sandbox, with your rights,
  as the checks after the model do; so a check that builds into a folder outside the
  workspace (a shared `CARGO_TARGET_DIR`, say) works while the model works too.
- **Tests that need loopback run through the checks tool** (issue #1768): the sandbox blocks
  loopback with the rest of the network, so a test that starts a local server or connects to
  `127.0.0.1` fails in the model's shell. Loopback stays blocked because it would let a model
  reach the agents' own loopback services: their MCP server, A2A and the web UI (on Windows,
  tests that clone a local repository are blocked too: see the next item). Instead, at
  `full` access, a Copilot or Claude model's `run_check` tool (MCP server `proofkin-checks`,
  see **Checks while it works**) runs, outside the sandbox, for a plan step with checks and
  for each pull request round (review, CI fix, merge):
  - the step's checks with a fixed command (in a round, the round's);
  - check `changed` on the workspace as it is now, comparing it with the commit the task
    started from, as the runtime runs it after the model (not in a round);
  - up to 20 tests named in one call. A Rust test goes by its full name (letters, digits,
    `_`, `::` and `-`), and the named ones run together in one run of the folder's test
    command with an exact filter: its `test` check, or else the first check that runs
    `cargo test` or `cargo nextest run` with options only (less `-q`, so the test harness
    says how each test went). A folder without one runs no Rust tests by name, and the tool
    says so. With `cargo test`, a test also goes by `TARGET::NAME`, as the claims name it
    (`pull_reviews::NAME`, `lib::MODULE::NAME`, `bin::NAME`): the tool lists that target's
    tests first (`-- --list`) and refuses a name it doesn't list, running none of the call's
    tests. A test file goes by its path under `tests/`, with
    `/`: a `.rs` file of an integration test target (`tests/NAME.rs`, or a file in
    `tests/NAME/` beside its `main.rs`) runs as that whole target, and a Node.js test file
    (`.test.cjs` or `.test.mjs`) runs alone with `node --test`. Anything else is refused
    before anything runs, and the call isn't counted: a space, a shell character, a
    backslash, a `..` segment, an absolute path, a path outside `tests/` or to no file there,
    an argument the tool doesn't take, no names at all, or more than 20;
  - one named test again and again (`repeat`, at most 100), to show how flaky it is: it
    stops at the call's time limit and says how many runs it made, passed and failed, the
    slowest, and what the first failure printed.

  These run as the checks after the model do: outside the sandbox, with your rights, in the
  workers' check slots, each call one run of at most 30 minutes, at most 10 calls a task:
  a retry, or another model the task falls back to, gets only the calls left.
  They are never evidence: only the checks the runtime runs after the model count. Models are
  told: the instructions of a plan step, a review round, a CI fix and a merge fix say that its
  shell's sandbox blocks loopback,
  other network access and (on Windows) Git's `sh.exe`, and to run the tests that need them
  through `run_check` (check `changed`, named tests, or a loop of one); a CI fix's prompt
  names the tests CI's log says failed (from cargo test,
  nextest or `node --test` output, at most 20, and only names the tool would run) and says
  to run them through the tool ([a test the sandbox
  blocked](docs/troubleshooting.md#a-test-the-sandbox-blocked)).
- **Tests that clone a local repository run through the checks tool too** (Windows, issue
  #1940): a test whose setup runs `git clone` over a local path can't run in the model's
  shell. In Proofkin these are the tests in `tests/pull_reviews.rs` and
  `tests/azure_repos.rs`, and the parts of `tests/agents.rs` that clone. The clone starts
  Git's MSYS `sh.exe`, and the sandbox denies it
  `NtCreateDirectoryObject(\BaseNamedObjects\msys-2.0…)` (`0xC0000022`), so the test fails in
  about half a second, before it reaches the code it tests; a fetch or push over a local path
  fails the same way. No sandbox policy can allow it: a policy grants file paths, and that
  named object isn't one. Such a test runs through `run_check` above, with a `cargo test`
  check:
  - **by name**, as the claims name it: `pull_reviews::NAME`, `azure_repos::NAME` or
    `agents::NAME`, up to 20 a call. The tool lists each target's tests first, refuses the
    call if one name isn't listed, and otherwise runs them with `--exact`, in one `cargo test`
    run per target. A unit test's full name, as CI's log prints it (`ui::tests::NAME`), runs
    the library's test even beside a `tests/ui.rs`. It answers how each test went and what a
    failure printed;
  - **in a loop**, for a stress step: one test with `repeat` N (at most 100) runs N times in
    a row. The loop stops early at the call's time limit, at a run that doesn't finish, or
    when the test doesn't run, and the tool answers with the runs it made of the N asked,
    how many passed and failed, the slowest run and what the first failure printed.

  A call, a whole loop included, is one of the task's 10 runs and takes at most 30 minutes.
  Nothing else runs outside the sandbox: the tool runs only the folder's own test command,
  with the target and the names it checked against that target's list, as a program and its
  arguments with no shell, and the model's own commands stay in the sandbox. Proofkin fixes
  this in the checks tool rather than in the tests because a stress loop needs the tool
  anyway, and named runs share its listing and runs; and because the code under test clones,
  fetches and pushes over local paths too (`src/github/git.rs`, `src/worktree.rs`), as other
  tests do, so rewriting these tests' setups would leave the next such test blocked
  ([a test that fails at its git
  clone](docs/troubleshooting.md#a-test-that-fails-at-its-git-clone-in-the-sandbox)).
- **The same Node.js as the agent**: a Copilot model's shell finds the Node.js the agent's
  own `node` runs, put first on its `PATH`, even when `node` is a version manager's shim
  (nvm for Windows, Volta) that can't find which version to run inside the sandbox.
- **The linker, the Windows SDK and Node.js, read and run only** (Copilot on Windows,
  issue #1319): rustc's MSVC target links with `link.exe` and the Windows SDK's libraries,
  in folders the sandbox otherwise hides, so a model's `cargo test` stopped at
  `linker 'link.exe' not found`. Proofkin finds the linker as rustc does (the `cc` crate's
  MSVC discovery) and grants read-only, which lets the shell read and run but never write:
  the linker's own folder and the folders on the `LIB` and `PATH` it runs with that lie in
  Visual Studio (a folder named `Microsoft Visual Studio…`) or Windows Kits, nothing else
  of that `LIB` and `PATH`; and Node.js's own folder, where `node` is found on `PATH` (its
  link followed). A folder that is, holds or lies in a credential folder or file above
  isn't granted, so those stay denied. On Linux and macOS, whose sandboxes read system
  folders anyway, nothing is added.
- **A developer prompt's MSVC environment** (Copilot on Windows, issue #1524): in the
  sandbox, rustc and the `cc` crate in build scripts can't search for Visual Studio (its
  setup API, `vswhere` and the registry fail there), so a model's builds still stopped at
  `linker 'link.exe' not found`, then at `failed to find tool "cl.exe"`. Proofkin also
  finds the C compiler `cl.exe` with the linker, and starts the Copilot CLI, whose
  environment the model's shell gets, with the variables a Visual Studio developer prompt
  sets: `PATH` with the toolset's `bin\HostX64\x64` (or the host's) and the Windows SDK's
  `bin` first, `LIB`, `INCLUDE`, `LIBPATH` and `VCINSTALLDIR`. With `VCINSTALLDIR` set,
  rustc and the `cc` crate take `link.exe` and `cl.exe` from `PATH`, as in a developer
  prompt. The values are the ones the `cc` crate's discovery gives the linker and the
  compiler, which keep the agent's own after the toolset's; `LIBPATH` (the toolset's
  library folders) and `VCINSTALLDIR` (Visual C++'s folder), which it doesn't give, come
  from the toolset found. The sandbox reads and runs, never writes, each folder these
  variables name in Visual Studio or Windows Kits, `cl.exe`'s and the `include` folders
  among them, and no folder they name elsewhere. The variables are set only in the CLI's
  environment, never in front of a command, where a `$env:PATH = …` would make the
  command name every `PATH` folder, which is refused (issue #1507). The CLI gets them when
  the agent starts: after updating Visual Studio, restart the agent.
- **A temp folder of the model's own**: each shell command runs with `TMP` and `TEMP`
  (and in bash `TMPDIR`) set to `.proofkin-tmp` in the task's workspace, made if missing,
  since the sandbox's own temp folder can be out of reach (the linker writes there). It
  needs no new grant, as the model may write in its workspace anyway; a task's commit
  always leaves it out, like a build cache, and it is removed when the model's run ends
  unless it was there before. Each command is checked as the model sent it, so what this
  setting names (the system temp folder the Copilot CLI takes `TMP` and `TEMP` for) doesn't
  count against it, while a command that names that folder itself, or any other path
  outside the workspace, is still refused (issue #1507). The model sees each command with
  this setting in front, as if it had written it, so a full-access task's instructions tell
  it that the folder is Proofkin's: not to delete it, and not to report it as its change
  (issue #1533). A command that deletes it anyway doesn't break the next one, which makes
  it again before the model's own part runs. A task's
  [images](#attachments-in-a-message) are written there too, owner-only, and go with its run.
- **`proofkin doctor` says whether a model can link here** (Windows): a line such as
  `OK   model linking (Rust) a model step can link and run tests: its shell gets a
  developer prompt's PATH, LIB, INCLUDE, LIBPATH and VCINSTALLDIR from the Copilot CLI, and
  its sandbox reads C:\...\link.exe, C:\...\cl.exe and 14 folders of Visual Studio and
  Windows Kits; Node.js in C:\Program Files\nodejs`, or `MISS` with why not: no MSVC linker
  found (install Visual Studio Build Tools with the C++ workload and a Windows SDK), a
  linker or C compiler outside Visual Studio and Windows Kits or in a credential folder, no
  Windows SDK, no C compiler (`cl.exe`), a variable of the developer prompt's environment
  the Copilot CLI would start without, or a folder one names in Visual Studio or Windows
  Kits that the sandbox can't read (issue #1524). It doesn't count against **Ready.**: only
  Rust steps need it.

On top of the sandbox, commands that name a URL, a path outside the workspace (other than
the dependency sources above), the home folder (`~`, `$HOME`, `$env:USERPROFILE`,
`%APPDATA%`, ...) or a credential file are refused before they run.

When a served task finishes, fails, is cancelled, runs out of time, or the agent stops,
the agent ends leftover processes that started during the task and are still working in
its own worktree. It also ends their process trees before removing the worktree. It leaves
the agent, its ancestors, and shared provider processes alone.

In a folder used without a worktree (including read-only tasks), cleanup waits for the
last task in that folder, or in a folder inside it or containing it, to end. The cleanup
covers all those folders. A working directory there is not enough: a process must have
started during a task in the group and still descend through live parents from this
agent's provider bridge or Copilot runtime. Processes working inside an active worktree
are left for that worktree's own cleanup. Unrelated processes are left alone, including
orphans whose parent has exited. The task's audit entry records how many eligible
leftovers it found and their program names. Checks still stop their own process trees.

Limits to know:

- **Sandboxed commands can still read other files your account can read** outside the
  workspace (only the credential folders and files above are denied). They have no network
  to send them anywhere, and only the task result goes back to the peer. On older Windows
  builds or Copilot CLIs without `denied_paths`, the credential folders and files are
  readable too. For untrusted peers keep them at `workspace-write`, or run the serving
  agent under a separate OS account or in a VM/container.
- **Searches see the whole workspace.** A `grep` over the workspace folder is approved as one
  request, so it can return lines from a `.env` inside it. Keep secrets out of the workspace
  you serve (or out of Git-ignored files in it).
- **Codex** confines writes and network with its own sandbox, but its sandbox does not stop
  reads outside the workspace (and on Windows the sandbox is limited). Serve Codex only to
  peers you trust, or run that agent under a separate OS account or in a container.
- Denied requests are printed in the agent's terminal (`copilot: denied ...`,
  `claude: denied ...`). Set `PROOFKIN_DEBUG_PERMISSIONS=1` to print every Copilot
  permission request.

- Each agent uses only its own profile's accounts and provider instances (see
  [Isolation guarantees](#accounts-and-profiles)). Delegating peers never get credentials.
- Prompts from a peer you allow to delegate run with your accounts and in your workspace,
  and the result goes back to that peer: anything the task can read, the peer can see. Only
  grant `--delegate` to people you trust, and `workspace-write`/`full` to fewer still.

## Test

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```

The tests use a fake executor and a fake bridge ([tests/fixtures/fake_bridge.mjs](tests/fixtures/fake_bridge.mjs)),
so they need Node.js but no LLM credentials. The multi-agent tests run real iroh QUIC
endpoints on localhost in local mode, so they need no internet.
`.\scripts\p2p.ps1 live-test` runs the end-to-end test over the internet.

Use the shared `wait()` helper only for integration test timeouts that bound waiting for
an expected result. The limit defaults to 300 seconds; set `PROOFKIN_TEST_WAIT_SECS` to
override it in nonnegative whole seconds. A passing test continues as soon as the result
arrives. Keep timeouts that check absence or timing fixed, with a comment explaining why.

## Evidence-driven development

This section is about how Proofkin itself is built. To run EDD on your own projects with
a team of agents, see [Evidence-driven development with agents](#evidence-driven-development-with-agents).

Debug builds and tests keep only line tables for Proofkin's own code, so backtraces still name
the file and line, and omit dependency debug information, to use less disk space and link
faster. To step through code with its variables in a debugger, restore full debug information
for one build with `cargo build --config 'profile.dev.debug=true' --config 'profile.dev.package."*".debug=true'`
(`profile.test` for `cargo test`). To set up a Windows worker so this repository's checks run
faster (a Defender exclusion, sccache, rust-lld), see
[Faster builds on a Windows worker](docs/troubleshooting.md#faster-builds-on-a-windows-worker).

Every behavior Proofkin promises is written down as a **claim**, with the evidence that
proves it: unit and integration tests, and checks from the live internet test. Claims live
in [evidence/claims.json](evidence/claims.json) and in files of their own in
[evidence/claims/](evidence/claims/), one per change, named `<issue>-<name>.json` (such as
`evidence/claims/1051-claims-per-change.json`) with the same `claims` list. For example:

```json
{ "id": "AUD-1", "claim": "Every task a peer asks an agent to run is recorded ... without the prompt text.",
  "tests": ["lib::audit::records_outcomes_without_the_prompt", "agents::delegation_needs_permission_and_respects_the_hourly_limit"],
  "live":  ["worker2 audited the refused request from worker1", "audit logs hold no prompt text"] }
```

[scripts/evidence.py](scripts/evidence.py) runs the gates and the tests, matches each result
to the claims of every claims file and writes a report. It gives the tests a temporary
Proofkin home so they can
run their own checks even when the harness holds a check slot, and sets
`PROOFKIN_RESOURCE_FLOORS=off` so they don't wait on the machine's resources (see
**Resource floors**). If you run `cargo test`
directly as a share check for this repository, give the tests a separate `PROOFKIN_HOME`.

Run the harness with:

```powershell
.\scripts\p2p.ps1 evidence         # fmt, clippy, tests -> claims (no credentials; what CI runs)
.\scripts\p2p.ps1 evidence -Live   # also the live internet test with real Copilot (needs gh sign-in)
# report: target\evidence\report.md (+ report.json, raw logs in target\evidence\logs)
```

It fails when a gate fails, any claim has missing or failing evidence, or a test or live
check proves no claim. Every claim needs evidence, and every test must prove a claim. Before
it runs anything, it checks that every claim has an `id` of its own across all the claims
files: two claims with the same id (as two pull requests can each add with the next free id,
and git merges without a conflict) fail it with a `DUPLICATE CLAIM ID` line for each, naming
the id, its file and the start of the claim, and a claim with a missing or empty id fails it
with `CLAIM WITHOUT ID`; renumber one and run it again. `python scripts/evidence.py --ids-only`
runs only that check, and `--test-output FILE` matches the claims against a saved
`cargo test` output, or a JUnit file of cargo-nextest, instead of running the tests. Where
[cargo-nextest](https://nexte.st/) is installed, as in CI, the harness runs the tests with it
(each test in a process of its own, the test files in parallel) and reads its results under
the same test ids; elsewhere, or with `--cargo-test`, it runs `cargo test`. The report lists
the 10 slowest tests (**Slowest tests**; `slowest_tests` in `report.json`) when nextest
timed them. When
a test fails, the output also lists each failed test as `TEST FAILED` with its id and
the first 30 lines of its output (if the tests didn't build, the last 40 lines of the test
log), and `report.json` (`failed_tests`) and `report.md` list them too. The Linux and Windows CI
workflows keep the whole report as the `evidence-report` or `evidence-report-windows`
artifact, respectively, and put `summary.md` on the run's summary page: the gates, the claims
counted by status with only the unproven ones in full, the failed and 10 slowest tests and
how many tests prove no claim. The whole report no longer fits GitHub's 1024 KB limit for a
step summary, so the workflows cut `summary.md` at 1000 KB too, with a note saying so.

Workflow for a change:

1. Write the claim first (what will be true), in a new claims file of the change's own,
   `evidence/claims/<issue>-<name>.json`, with an id no other claim uses. Leave
   `evidence/claims.json` as it is: claims there stay where they are, but a change that adds
   to its end conflicts with every other pull request that does. To change what an existing
   claim says, edit it where it is.
2. Add the tests (and a live check in `scripts/live_test.py` if it involves real peers or
   providers) and list them under the claim. Test ids are `<target>::<path>` as printed by
   `cargo test`, without `::tests` (`lib::...`, `bin::...`, or the file name in `tests/`).
   A live check that needs something not everyone has is listed as
   `{"check": "<name>", "needs": "<VARIABLE>"}`: it counts only while that variable is set,
   as `PROOFKIN_LIVE_WORKIQ` is for the Work IQ checks of `scripts/live_workiq.py`.
3. Implement until `.\scripts\p2p.ps1 evidence` passes. Run with `-Live` before a release.
4. Document it. A feature's long description goes in a page of its own in `docs/` (like
   [docs/stand-in.md](docs/stand-in.md)), linked from the README with a sentence or two,
   rather than growing the README's shared sections, which every pull request would then
   change.
5. Keep the report (`target\evidence\report.md`) with the PR or release as its evidence.

The web UI's node tests (`tests/*.test.cjs`, each run by a test in `tests/ui.rs`) load
the page's script through one loader, [tests/app-loader.cjs](tests/app-loader.cjs), never by
reading it or picking out its functions themselves. The script is in parts, `ui/app/*.js`, one
per panel or section, which the page gets as one classic script, `/app.js`: `src/ui.rs` joins
them with `concat!` in their names' order (a new part goes in that list too), and the first
part's `"use strict"` covers them all. `loadApp(sandbox, ...code)` gives the sandbox every
top-level `function` of every part (declared in strict mode, none of the page's own code run;
a stack names the part's file and line), then runs `code`, the pieces the test needs: a
section (`slice(start, end)`) or a statement (`statement("let draftTree")`), found in
whichever part holds it. A function the test runs can then call any helper app.js declares,
so a new helper needs no change in the tests. Define fakes after it
(`Object.assign(loadApp({}), { api })`), and write app.js's top-level helpers as `function`
declarations, not `const` arrows, which the loader doesn't see.

## Troubleshooting

For plan steps, resumes, pull requests, workers that can't build, slow Windows builds, slow
work and plan check messages, see [docs/troubleshooting.md](docs/troubleshooting.md). This
table covers install, sign-in and connection errors.

| Symptom | Fix |
| --- | --- |
| `this proofkin was built from source` | Update it the way you built it, or use the [installer](#install-no-source-code-or-rust-needed) to switch to a release binary. |
| `vX.Y.Z has no SHA256SUMS` | This older release can't be checked by `--upgrade`. If you need that version, use the [installer](#install-no-source-code-or-rust-needed). |
| `vX.Y.Z has no attestation of who built it (ATTESTATIONS.jsonl)` | The release (or a mirror's copy of it) doesn't carry its release workflow's attestation, so upgrades refuse it. If it's an older release published before releases were attested, `proofkin --upgrade-unattested X.Y.Z` installs it after checking its `SHA256SUMS`; agents don't. A mirror must copy `ATTESTATIONS.jsonl` with the archives. See [who built a release](#install-no-source-code-or-rust-needed). |
| `vX.Y.Z's attestation doesn't show that owner/name's release workflow built it` | The attestation names another repository, workflow or tag, or doesn't verify with Sigstore's keys, so nothing was installed. A mirror's archives must be the original release's, with its attestations; anything else is not that repository's build. |
| `vX.Y.Z's attestation names owner/name's release workflow, but this proofkin can't check it` | The attestation is from a transparency log, certificate authority or timestamp authority, or in a bundle format, newer than this binary knows, as after Sigstore rotates a key or changes how it logs. Nothing was installed. Install vX.Y.Z on that machine with the installer (`.\install.ps1 -Version vX.Y.Z`, or `PROOFKIN_VERSION=vX.Y.Z sh install.sh`); `proofkin --upgrade` works again after that. See [when Sigstore changes](#install-no-source-code-or-rust-needed). |
| `this agent's owner pinned it to vX.Y.Z or older` | The agent's owner limited the releases a boss may ask it to install. Its owner can raise or remove the pin with `proofkin plans upgrade-pin <version>\|off --profile P`. |
| `GitHub's limit on requests without a token from this network is used up` | Every machine behind the same public IP address shares GitHub's 60 lookups an hour without a token. Sign in the GitHub CLI (`gh auth login`, with `gh` on `PATH`) as the user that upgrades, or set `GH_TOKEN`, then try again; or wait until the time it gives. See [the upgrade's tokens](#install-no-source-code-or-rust-needed). |
| `... is being upgraded by another proofkin process; try again` | Another proofkin process, such as another agent of the same install, was installing a release there. An agent a boss asked waits up to 2 minutes for it before it says this, and the boss then asks it again after 30 seconds, up to 3 times ([agents that share one install](#shared-install-upgrades)). If the feed says **Stopped asking**, or `proofkin --upgrade` said it, ask or run it again once the other install has finished. |
| `GitHub refused the GitHub CLI's token` | Its sign-in expired or was revoked: run `gh auth login` again (check with `gh auth status`), or set `GH_TOKEN`. |
| `can't replace ...` | Make sure you can write to the folder containing the real executable, or use the [installer](#install-no-source-code-or-rust-needed) to install into a folder you own. |
| `cargo` / `rustc` is not recognized | The terminal was opened before Rust was installed. VS Code terminals keep VS Code's old `PATH`, so **fully quit and reopen VS Code** (a new terminal tab is not enough), or use `.\scripts\p2p.ps1`, which reloads `PATH` itself. |
| `error calling dlltool 'dlltool.exe': program not found` | GNU toolchain without MinGW-w64: do Option A step 3, then open a new terminal. |
| `linker 'link.exe' not found` | MSVC toolchain without Build Tools: do Option B step 1, or switch with `rustup default stable-x86_64-pc-windows-gnu` and use Option A. |
| `copilot-sdk` requires a newer rustc | `rustup update stable` |
| `Copilot CLI not found` | Install the Copilot CLI and open a new terminal, or set `COPILOT_CLI_PATH`. |
| `the Copilot CLI ... speaks protocol v5, but this proofkin speaks v4` | The Copilot CLI updated itself past the protocol this proofkin's Copilot SDK speaks. If it kept an earlier version that matches, agents use that one by themselves (`proofkin doctor` says which). Otherwise set `COPILOT_CLI_PATH` to a Copilot CLI that matches (e.g. `npm install -g @github/copilot@<version>`), or update proofkin when a release supports the new protocol. |
| `the Copilot CLI ... speaks protocol v3, but this proofkin speaks v4` | The Copilot CLI, or the one `COPILOT_CLI_PATH` names (a pin to an old version), is older than the protocol this proofkin speaks. If another one here speaks v4, agents use it and the message says which; once the `copilot` on `PATH` does, remove `COPILOT_CLI_PATH`. If none does (`and no other Copilot CLI here does`), update the Copilot CLI (`winget upgrade GitHub.Copilot` or `npm install -g @github/copilot@latest`) or remove `COPILOT_CLI_PATH`. |
| `bridge script ... not found` / `Cannot find package '@anthropic-ai/claude-agent-sdk'` | Run `npm install` in `bridge\`, or pass `--bridge`. |
| `npm install` fails with `ERR_SSL_..._HANDSHAKE_FAILURE` | Your network blocks the public npm registry. Use your internal feed, e.g. `npm install --registry <feed-url>`. |
| `Not logged in · Please run /login` (claude) | Sign the agent's profile in: `proofkin auth login claude --profile <profile>`. |
| `401 Unauthorized` (codex) | Sign the agent's profile in: `proofkin auth login codex --profile <profile>`. |
| `<provider> is not signed in for profile '<p>'` | The agent's profile has no account for that provider; run the printed `auth login` command. Agents never borrow the machine's global sign-in. |
| `no GitHub CLI token for <user> on <host>` | Sign that account in to gh: `gh auth login --hostname <host>` (or `proofkin github login --new --host <host> --profile <p>`), then check `gh auth status`. |
| `the GitHub account <user> can't use projects yet` | Its token lacks the `project` scope the tracker's board needs: **Grant access** on the Tracker card, or `proofkin github grant project --profile <p>`. |
| `Copilot rejected this profile's token` | The token is invalid, expired, or the account has no Copilot access. Sign in again with `auth login copilot`. |
| Windows Firewall prompt on first run | Allow it for direct (faster) connections; if blocked, agents still connect through the relays. |
| `! refused connection from <id>` | That key is not on this profile's allowlist. If it should be: `proofkin peers allow <id> --profile <p> --name <n>`. |
| `<id> is not on the allowlist` when dialing | Allowlist the peer first; agents only dial allowlisted keys. |
| Through a Dev Tunnel the web UI says **Connecting…** instead of asking for the GitHub sign-in, or *This tunnel forwards the page as localhost* | The tunnel's port rewrites the `Host` and `Origin` headers to `localhost` (a Dev Tunnel's default), so the tab looks like one on the agent's computer: older versions waited for the link, and this one refuses the page ([#993](https://github.com/mcbelton/proofkin/issues/993)). On the agent's computer run `devtunnel port update <tunnel> -p <port> --host-header unchanged --origin-header unchanged` (`devtunnel list` shows the tunnel; the port is the web UI's, such as 7420), then reload the page. See [Reach the web UI through a Dev Tunnel](#reach-the-web-ui-through-a-dev-tunnel). |
| Through a Dev Tunnel the status pill says **Live updates delayed: refreshing every 10 s** | The tunnel isn't passing the page's live stream on, so the page reads the state every 10 seconds while the tab is shown and keeps trying the stream. If it keeps saying so, the tunnel's port is likely wedged: in the tab's developer tools, `GET /api/state` answers but `GET /api/events` never gets response headers ([#1080](https://github.com/mcbelton/proofkin/issues/1080)). Make a new tunnel or port, `proofkin ui hosts add` its host, then `proofkin ui hosts remove` the old one; for a tunnel set up under **Settings** › **Remote access**, its check says the relay wedged the port and **Replace** (`proofkin ui tunnel replace --yes`) does all of that. See [Reach the web UI through a Dev Tunnel](#reach-the-web-ui-through-a-dev-tunnel). |
| Peers never connect (`+ name` doesn't appear) | Both sides must allowlist each other; check `peers list` on both. Check `warning: no relay reachable` at startup: the network must allow outbound HTTPS to `*.iroh.link` (or UDP), or to the profile's own relays ([Enterprise networks and GitHub policies](#enterprise-networks-and-github-policies)). On an isolated LAN use `--network local`. |
| `does not accept tasks from <name> (not allowed to delegate)` | The worker's owner must allow you with `peers allow ... --delegate`. |
| `reached its limit of N tasks per hour` | Wait, or the worker's owner raises it with `peers allow ... --delegate --tasks-per-hour M`. |
| `reached its cap of N tasks a day on <worker>'s accounts` | The worker's owner capped what your tasks may use of its accounts (tasks, tokens or premium requests, per day or month). Wait until the day or month the message names, or ask the owner to raise the cap (`proofkin peers caps <you> ...`). |
| `GitHub's rate limit for <user>'s token is low` (or `ran out`) | The agent checks pull requests less often until the limit resets, then as before; nothing needs doing. If it happens often, fewer plans with pull requests at once, or another account for some of them, lower the calls ([GitHub's rate limits](#github-rate-limits)). |
| `the agent's runtime stalled: its heartbeat hasn't moved for 30 s of awake time, since 2026-12-04 15:20:37` | The agent ran none of its tasks for that long (30 s, sometimes a few more) since that local time, so its peers, plans and web UI got no answer from it ([#855](https://github.com/mcbelton/proofkin/issues/855)). Time in standby doesn't count. It says so once per stall, on its standard error: in its terminal, in `service.log` in the profile folder for a [sign-in service](#running-an-agent-unattended), or in `agent.log` in a digital worker's profile folder. Give it a few minutes to say it recovered (next row). If it doesn't, [get a stack](#getting-a-stack-from-a-hung-agent) before you restart it, since a restart loses where it's stuck. Then stop it: Ctrl+C may not work while it's stalled, so close its terminal, or choose **End task** on its `proofkin.exe` in Task Manager (a sign-in service starts it again, and so does the owner's agent that runs a digital worker, after 5 s). Report the stall with the stacks and the lines around the message. |
| `the agent's runtime recovered: the stall lasted 1 min 36 s of awake time` | The agent runs its tasks again after the stall above; nothing needs restarting. A stall is still a bug: report it with both lines, and if it happens again, [get a stack](#getting-a-stack-from-a-hung-agent) while it lasts. |
| `the owner's agent closed this digital worker's input 30 s ago, and it hasn't stopped since: ending it` | In a digital worker's `agent.log`: its owner's agent stopped or ended, and the worker was stuck while it stopped, so it ended itself rather than run on without its owner ([Run by its owner](#digital-workers)). Its owner's agent starts it again when it next starts, if it starts with it. If this keeps happening, report it with the lines before it. |
| `export ordinal too large` when linking `iroh` (Windows GNU) | Keep the `[patch.crates-io]` entry for `vendor/iroh` in `Cargo.toml` (see [vendor/iroh/VENDORED.md](vendor/iroh/VENDORED.md)). |

### Getting a stack from a hung agent

A stack shows where each of an agent's threads is stuck, which a restart loses. On Windows:

1. **Dump the agent while it hangs.** In Task Manager, on the **Details** tab, right-click
   the agent's `proofkin.exe` and choose **Create dump file**. Task Manager says where it
   wrote the dump (`proofkin.DMP` in your `%TEMP%` folder). If several `proofkin.exe` are
   running, right-click a column heading, choose **Select columns** and add
   **Command line**: the agent is the one started with its options, such as
   `--profile boss`. The one with `service run` is a sign-in service's supervisor, not the
   agent.
2. **Get the symbols of the same build.** Download `proofkin-<target>-symbols.zip` from the
   [release](https://github.com/mcbelton/proofkin/releases) of the agent's version, for its
   target:
   `https://github.com/mcbelton/proofkin/releases/download/v<version>/proofkin-<target>-symbols.zip`.
   The version is what `proofkin --version` says, unless you upgraded after the agent
   started: it still runs the version the upgrade replaced
   (`Upgraded proofkin <version> -> ...`). The target is `x86_64-pc-windows-msvc`, or on
   Windows on Arm the one the installer downloaded (it said
   `Downloaded proofkin-aarch64-pc-windows-msvc.zip (Arm64)`, or the x86_64 one). Unzip
   its `proofkin.pdb` into a folder of its own, such as `C:\symbols\proofkin-<version>`.
   Older releases have no symbols archive.
3. **Read the stacks.** Install WinDbg (`winget install Microsoft.WinDbg`), open the dump
   (**File** > **Start debugging** > **Open dump file**) and run in its command window:

   ```text
   .sympath+ C:\symbols\proofkin-<version>
   .reload
   .logopen C:\symbols\proofkin-stacks.txt
   ~*k
   .logclose
   ```

   `~*k` shows every thread's stack, with the agent's own functions as `proofkin!...`. If
   they show as `proofkin+0x...` instead, the `proofkin.pdb` is from another version or
   target: WinDbg takes only the one built with that `proofkin.exe`.
4. **Report it** with `proofkin-stacks.txt` and the lines around the stall message (see
   [#855](https://github.com/mcbelton/proofkin/issues/855)). Share the stacks, not the
   dump: it holds the agent's memory, its tokens and keys too.

## Layout

- [src/protocol.rs](src/protocol.rs): wire messages (`hello` with addresses, capabilities, models and the models its accounts offer, and its operating system, `peers`, `chat`, `private_chat`, `task_request` (with a turn's or task's images, only to the peer that runs it), `task_result`, `task_cancel`, `task_progress`, `load`, `shares`, `models`; unknown types are ignored) and the `p2pagents/1` ALPN; chat context uses a separate, one-shot stream
- [src/agent.rs](src/agent.rs): `Agent` node on an iroh endpoint: allowlist enforcement, dialing, gossip, auto-reconnect, broadcast, task delegation with permissions and hourly limits, task slots and queue, live progress and load reports, the task grace for dropped peers, shutdown (telling peers)
- [src/awake.rs](src/awake.rs): waits that count only the time the machine is awake (the task grace, a model run's limit, `timeout=`)
- [src/watchdog.rs](src/watchdog.rs): the runtime-stall watchdog: a task on the agent's runtime beats every second, and a thread of its own says on stderr when the beats stop for 30 s of awake time and when they go on again
- [src/trust.rs](src/trust.rs): allowlist (`peers.json`) and `p2pa1...` tickets
- [src/llm/mod.rs](src/llm/mod.rs): `Provider`, `Access`, `LlmTask`, the `Executor` trait and `SdkExecutor`
- [src/llm/copilot.rs](src/llm/copilot.rs): per-agent Copilot instance on the official Rust SDK (own token and `COPILOT_HOME`, and the developer prompt's MSVC environment its model's shell gets on Windows), with per-access tool allowlists and the path-checking permission handler
- [src/llm/policy.rs](src/llm/policy.rs): workspace confinement, credential-file and code-execution-file rules, shell command scan, and what the shell sandbox may read of the Rust toolchain, the MSVC linker and C compiler with their developer prompt's environment, the Windows SDK and Node.js, and the model's temp folder
- [src/changed_tests.rs](src/changed_tests.rs): the built-in [`changed` check](#the-changed-check): the Rust tests a change adds or edits and the unit tests of the source files it changes, each run by name, and checked again on the commit the step started from when they fail
- [src/profile.rs](src/profile.rs): profiles: private provider homes, per-profile secret storage, environment isolation, digital workers (owner accounts, role), one agent per profile
- [src/workers.rs](src/workers.rs): digital workers: create (folders, both allowlists), delete, and the supervisor that runs them as background agents of their owner, starts again those that stop on their own, and takes over those that start with their owner but run out of its reach
- [src/auth.rs](src/auth.rs): `auth login/status/logout` for Copilot, Claude and Codex
- [src/llm/bridge.rs](src/llm/bridge.rs): client for the Node bridge (multiplexed JSON lines over stdio)
- [bridge/index.mjs](bridge/index.mjs): Node bridge calling the Claude Agent SDK and Codex SDK
- [src/setup.rs](src/setup.rs): `setup` (installs the embedded bridge) and `doctor`
- [src/start.rs](src/start.rs): Get started's steps (each done or what's missing) and `proofkin start`; [src/ui/start.rs](src/ui/start.rs): its API (`/api/start`); [ui/start.js](ui/start.js): its page in the web UI (see [Web UI](#web-ui) and [docs/get-started.md](docs/get-started.md))
- [src/audit.rs](src/audit.rs): per-profile audit log of peers' tasks (`audit.jsonl`, no prompt text) with the usage providers reported, summed per peer and provider, and the images sent with them by name, type, size and SHA-256; and each topic or skill of the owner's a plan step shared with a peer, by name, size and SHA-256
- [src/images.rs](src/images.rs): the images sent with a message, their limits and checks, and the owner-only stores that keep them beside their message and remove them with it; [src/llm/images.rs](src/llm/images.rs): which providers, models and peers take images, and the files a runner writes them to in `.proofkin-tmp`; [src/ui/images.rs](src/ui/images.rs) and [src/ui/plan_images.rs](src/ui/plan_images.rs): the web UI's API for them; [ui/app/62-images.js](ui/app/62-images.js): a message box's images, their thumbnails and the full-size view (see [Attachments in a message](#attachments-in-a-message)); [src/attachments.rs](src/attachments.rs) and [src/attachments/](src/attachments): the documents, knowledge topics, links and Microsoft 365 files attached to a message, read into text, cut, redacted and given to its runner as external content, and saving one as a knowledge topic; [src/ui/attach.rs](src/ui/attach.rs) and [ui/app/63-attach.js](ui/app/63-attach.js): the **+** menu and its API
- [src/audit_export.rs](src/audit_export.rs): sends the audit log, as it's written, to a file share, syslog or an HTTPS endpoint, with the agent's proven account and the requester's, keeping what a failing sink hasn't taken
- [src/factory/](src/factory) and [factory/templates/](factory/templates): the agent factory: blueprints checked against the profile and linted for least privilege (`blueprint.rs`), eval suites and their graders (`evals.rs`), the profile's factory store, with builds kept by their hash (`store.rs`), the built-in templates (`templates.rs`), drafts written by the owner's model (`draft.rs`), builds (`build.rs`), capabilities resolved against the owner's folders (`capabilities.rs`), the models an agent is evaluated and runs on (`routing.rs`), a worker's memory and lessons (`memory.rs`), evaluations: the built-in adversarial suite (`adversarial.rs`), the runner on the owner's evaluation worker (`runner.rs`), signed reports and the release gate (`report.rs`) and judges (`judge.rs`), agents as code and the `agent:*` checks (`code.rs`), releases and sign-offs (`release.rs`, `signoff.rs`), deployments, canaries and budgets (`deploy.rs`), the lifecycle (`lifecycle.rs`), metrics (`metrics.rs`), drift watches (`drift.rs`), improvements (`improve.rs`), publishing, the catalog and imports (`catalog.rs`), and `proofkin factory` (`cli.rs`, `manage.rs`); [src/ui/factory.rs](src/ui/factory.rs), [src/ui/releases.rs](src/ui/releases.rs), [src/ui/sharing.rs](src/ui/sharing.rs), [ui/factory.js](ui/factory.js) and [ui/factory-share.js](ui/factory-share.js): its web UI API and card
- [src/shares.rs](src/shares.rs): shared folders (built-in read-only `.proofkin-data` folder, named shares with a maximum access, their checks and MCP servers)
- [src/check_detect.rs](src/check_detect.rs): [proposed checks](#proposed-checks-and-try-checks): the checks a folder's build files and CI workflows propose, each with where it came from, and Try checks, which runs them once on the default branch
- [src/check_tools.rs](src/check_tools.rs): [other stacks' tools](#other-stacks-tools): the tools besides Rust's that a folder's checks need (from each command's first words, wrappers and make targets), the versions its repository asks for, what doctor reports of each with its fix, and what peers learn
- [src/mcp.rs](src/mcp.rs): owner-defined MCP servers (validation, access rule, secrets hidden from listings, provider config), MCP configuration files and server templates with placeholders
- [src/plugins.rs](src/plugins.rs): plugins (sources, fetching for review, the Copilot CLI, Claude Code and Agent Plugins layouts, marketplaces, the profile's plugin store, offers made from templates)
- [src/store.rs](src/store.rs): atomic writes and file locks for the profile's JSON files
- [src/standin.rs](src/standin.rs) and its modules [src/standin/settings.rs](src/standin/settings.rs), [src/standin/topics.rs](src/standin/topics.rs), [src/standin/judging.rs](src/standin/judging.rs), [src/standin/responding.rs](src/standin/responding.rs) and [src/standin/text.rs](src/standin/text.rs): the stand-in's settings (`standin.json`: on or off, away, label, audience, escalation contact, limits, model, stand-in agent, sensitivity labels, retention, topics, never-answer subjects), its topics checked against the profile's knowledge base (and the sensitivity labels of the Microsoft 365 content in it), skills and MCP servers, whether it would be active now, and what `proofkin standin show` prints; the fixed answer rules, the model's topic routing and answer from one topic with its sources (or the reason it takes a message) by the built-in instructions or the stand-in agent's active release (checked to carry the stand-in template's eval cases and fixture), the take-a-message and answer replies in plain text, the one function every reply goes through to carry the label, and what `proofkin standin ask` prints; see [docs/stand-in.md](docs/stand-in.md)
- [src/standin/log.rs](src/standin/log.rs): the stand-in's log of the questions from Teams and peers (`standin/log.jsonl`, owner-only, with secrets redacted), the audit note that keeps only the kind of decision, the queue of taken messages until they are marked done, and retention, which the agent applies when it starts and once a day
- [src/standin/polls.rs](src/standin/polls.rs): the stand-in's poll times (`standin-polls.json`, owner-only, times only): the Teams chat watcher's last poll, whether the agent ran as the sign-in service, the poll due next, and when the agent wasn't running when one was due, as `proofkin standin show` and the web UI say them
- [src/boundary.rs](src/boundary.rs): the external-content envelope and standing rule against prompt injection
- [src/develop.rs](src/develop.rs) and [skills/lead.md](skills/lead.md): lead sessions (the profile's `develop` folder, limits, the conversation a turn reads) and the lead's instructions; [src/ui/develop.rs](src/ui/develop.rs): their API, turns and the per-turn lead tools (see [Lead sessions](#lead-sessions)); [src/ui/develop/follow.rs](src/ui/develop/follow.rs): their follow-through (see [Follow-through](#follow-through)); [src/ui/develop/watch.rs](src/ui/develop/watch.rs), [src/ui/develop/upkeep.rs](src/ui/develop/upkeep.rs) and [src/ui/develop/never.rs](src/ui/develop/never.rs): keeping watch, its sweep, the tools that keep what runs going and what it never does (see [Keeping watch](#keeping-watch)); [src/ui/develop/after.rs](src/ui/develop/after.rs): the plans a lead keeps until an issue or pull request is done (see [Reviews, recovery and plans that wait](#reviews-recovery-and-plans-that-wait)); [ui/develop.js](ui/develop.js): the composer's Lead tab
- [src/redact.rs](src/redact.rs): secret redaction of results, check output, knowledge and alerts
- [src/schedule.rs](src/schedule.rs): scheduled plans (`--when` parsing, `schedules.json`, the scheduler)
- [src/plan.rs](src/plan.rs) and [src/plan/](src/plan): squads (`squads.json`), plan parsing and validation (claims, checks, approvals), and the dependency-ordered plan runner (load-aware squad picks, rerouting, timeouts)
- [src/team.rs](src/team.rs): team steps: team plans, handing work down a level, and the lead's team run with its progress reported upward
- [src/evidence.rs](src/evidence.rs): signed evidence records, owner-defined checks (run with a timeout, process tree killed) and retry prompts
- [src/worktree.rs](src/worktree.rs): per-task git worktrees and branches, commits and patches, the unfinished work a stopped task keeps, and the work a pull request round hands on when its step moves
- [src/runs.rs](src/runs.rs): evidence runs: verdict per claim, Markdown reports, offline signature re-verification
- [src/knowledge.rs](src/knowledge.rs): the knowledge base (topics, context for prompts, troubleshooting guides); [src/knowledge/scope.rs](src/knowledge/scope.rs): the sharing scopes of topics and profile skills; [src/plan/sharing.rs](src/plan/sharing.rs): what a step's prompt takes of them to the peer that gets it, its approvals and audit lines; [src/agent/knowledge_shares.rs](src/agent/knowledge_shares.rs): those approvals, and what a peer holds of other people's knowledge for its owner (see [docs/knowledge-sharing.md](docs/knowledge-sharing.md))
- [src/playbooks.rs](src/playbooks.rs) and [playbooks/](playbooks): bootstrap, discover, sdlc, learn, spec, design, implement-spec, implement-speckit, rehearse, brief, agent-factory, release and develop-sdlc plan templates, and the playbooks a profile saves; [src/spec_import.rs](src/spec_import.rs): Spec Kit and OpenSpec specs, and spec documents from SharePoint or OneDrive, as claims, knowledge and plans; [src/docx.rs](src/docx.rs): a Word document's text as Markdown (headings, lists, tables), read with size limits
- [src/spec.rs](src/spec.rs) and [spec-starter/](spec-starter): the built-in spec checks (`spec:spec`, `spec:api`, `spec:ux`, `spec:trace`) and the `spec init` starter package
- [src/design.rs](src/design.rs) and [design-starter/](design-starter): the design and review checks (`design:arch`, `design:data`, `design:threats`, `design:tests`, `design:ops`, `review:decks`, `review:rehearsal`) and the `design init` starter
- [src/ready.rs](src/ready.rs), [design-starter/ready/](design-starter/ready) and [playbooks/readiness.plan](playbooks/readiness.plan): [production readiness](#production-readiness), the `ready:requirements`, `ready:checklist` and `ready:gaps` checks, and the gaps the tracker files as issues
- [src/perf.rs](src/perf.rs), [skills/perf.md](skills/perf.md) and [playbooks/perf.plan](playbooks/perf.plan): [performance tests](#performance-tests-perf): the `perf` check's metrics from k6, criterion or `metrics.json`, the runs kept by branch, the baseline and SLO comparison, the `perf:analysis` check and the issues its fixes become
- [src/docs_review.rs](src/docs_review.rs), [playbooks/review-docs.plan](playbooks/review-docs.plan) and [playbooks/improve-docs.plan](playbooks/improve-docs.plan): [reviewing documents with a model](#review-documents-with-a-model), the `review:findings` check and improving from picked findings
- [src/render.rs](src/render.rs): Markdown to self-contained HTML: Marp decks as slide shows, documents as pages, without raw HTML
- [src/preview.rs](src/preview.rs): sandboxed previews of UX prototypes and review packs (from a step's patch, a shared folder or an approval request)
- [src/docs.rs](src/docs.rs), [ui/docs.js](ui/docs.js), [ui/docs-reader.js](ui/docs-reader.js) and [ui/docs-reader.css](ui/docs-reader.css): [the Documents view](#the-documents-view): a run's, a shared folder's or a linked repository's Markdown documents and Mermaid diagrams, drawn in the sandbox
- [src/ops.rs](src/ops.rs): monitors, metrics, incidents, TSG auto-fix, the debugging agent and ops reports
- [src/skills.rs](src/skills.rs) and [skills/](skills): built-in and profile skills (instructions for plan steps); [src/repository_skills.rs](src/repository_skills.rs): a repository's own skills (`.proofkin/skills/`), read by the peer that runs a step (see [docs/skills.md](docs/skills.md))
- [src/github.rs](src/github.rs): GitHub sign-in, linked repositories (clone, sync, push task branches, pull requests); [src/github/clones.rs](src/github/clones.rs): [the boss's linked clones](#linked-clones), brought up to date before it drafts, checks or starts a plan and every 10 minutes, and the `old_clone` warning for one it reads as it is
- [src/repo_access.rs](src/repo_access.rs): [linked repositories follow GitHub's permissions](#linked-repositories-follow-githubs-permissions): what other people's peers' proven GitHub accounts may do in the linked repositories shared with them, checked when sharing, before their work and once after the upgrade
- [src/repo_account.rs](src/repo_account.rs): the account a connected repository uses (gh auth, az login, or a GitHub or Azure DevOps token kept only in the OS credential store), the host its remote names, and the check that it reaches the repository; see [docs/repository-accounts.md](docs/repository-accounts.md)
- [src/repo_connect.rs](src/repo_connect.rs): [Connect a repository](#connect-a-repository): the URL's host, and each stage (clone on the workers, checks from the build-run-discovery task, the skill, CI, a first plan), what it finds and what the owner's OK changes; its API is [src/ui/repo_connect.rs](src/ui/repo_connect.rs); see [docs/connect-repository.md](docs/connect-repository.md)
- [src/repo_fit.rs](src/repo_fit.rs): how well Proofkin fits a connected repository (`proofkin repo show`, `GET /api/repos/{folder}/fit`): its Host, Tracker, CI, Merge rules and Workers rows, built from what Connect a repository and `proofkin doctor` kept; see [docs/connect-repository.md](docs/connect-repository.md#how-well-proofkin-fits-it)
- [src/repo_skill.rs](src/repo_skill.rs): [Learn this repository](#learn-this-repository): what drafting reads of a linked repository, the prompt, the draft kept for review, and the saved skill that goes with the folder's model tasks, or the pull request that proposes the repository's own skill (`.proofkin/skills/<name>.md`)
- [src/repo_lessons.rs](src/repo_lessons.rs) and [src/repo_lessons/proposals.rs](src/repo_lessons/proposals.rs): [development lessons](docs/skills.md#development-lessons): the facts a plan's peers record, the gathering from a merged pull request, the lessons the boss keeps for each linked repository, and the lessons pull request that proposes them to its development skill; their API is [src/ui/repo_lessons.rs](src/ui/repo_lessons.rs)
- [src/pulls.rs](src/pulls.rs): pull request steps: the folder's agent opens the pull request with the work before it (only work it signed for the peer that asks) and follows it until it is merged or closed, on GitHub or Azure Repos by the repository's host
- [src/azure_repos.rs](src/azure_repos.rs): pull request steps, their review rounds, branch policies and build validations (their CI), and the boss's merges on Azure Repos, through the Azure CLI; see [docs/azure-repos.md](docs/azure-repos.md)
- [src/add_ci.rs](src/add_ci.rs): [Add CI](#repositories-without-ci): the workflow that runs a folder's checks on GitHub, with its stack's OS and toolchains, and the pull request that adds it to a linked repository without CI
- [src/tracker.rs](src/tracker.rs): tracked work: plan runs as GitHub issues and sub-issues on a GitHub Project's board (GraphQL through `gh`), or as a work item with a Task per step in an Azure DevOps project's Azure Boards, through the Azure CLI ([src/tracker/boards.rs](src/tracker/boards.rs); see [docs/azure-devops.md](docs/azure-devops.md#azure-boards))
- [src/workiq/](src/workiq): the Work IQ MCP client (streamable HTTP, JSON or SSE replies, session renewal, cached `tools/list`, typed `retrieve`, `ask`, `fetch`, `fetch_blob` and `list_agents` calls, classified `WorkIqError`s with a fix and the request ids, and safe retries: one token refresh on 401, throttling waited for, transient failures of read tools backed off, changes never sent again) behind a `Transport` trait, and the content policy (`content.rs`: only `allowed` results, label allowlist per audience, redaction, size cap, envelope), the gateway (`gateway.rs`: a task's own MCP address on 127.0.0.1 for `mcp=workiq`, with a bearer that ends with the task), and spec documents (`document.rs`: a Word, Markdown or text document on SharePoint or OneDrive by its link, for `spec import --from`); see [docs/work-iq.md](docs/work-iq.md)
- [src/llm/changes.rs](src/llm/changes.rs): workspace snapshots and the "files changed" report on task results
- [evidence/claims.json](evidence/claims.json), [evidence/claims/](evidence/claims/) (a claims file per change), [scripts/evidence.py](scripts/evidence.py): claims and the evidence harness (see [Evidence-driven development](#evidence-driven-development))
- [install.ps1](install.ps1), [install.sh](install.sh): install prebuilt binaries from GitHub releases
- [Dockerfile](Dockerfile), [deploy/](deploy): the container image, and the compose file with Caddy for TLS that runs it on a VPS ([docs/vps.md](docs/vps.md))
- [scripts/image-smoke.sh](scripts/image-smoke.sh): the container image's smoke test, which CI and releases run
- [src/main.rs](src/main.rs): interactive CLI
- [src/ui.rs](src/ui.rs): web UI server (`--ui`): loopback-only, token-guarded JSON API and Server-Sent Events; [src/ui/tools.rs](src/ui/tools.rs): its plugins, MCP servers and skills API; [src/ui/workers.rs](src/ui/workers.rs): its digital workers API; [src/ui/models.rs](src/ui/models.rs): its Models dialog API; [src/ui/standin.rs](src/ui/standin.rs): its stand-in API; [src/ui/repo_skill.rs](src/ui/repo_skill.rs): its API for a linked repository's skill (`GET`, `PUT` and `DELETE /api/repos/{name}/skill`, `POST` and `DELETE /api/repos/{name}/skill/draft`, `POST /api/repos/{name}/skill/pull-request`); [src/ui/connect.rs](src/ui/connect.rs): the MCP server and A2A agent other agents connect to
- [ui/](ui/): the web app (HTML/CSS/JS, embedded in the binary), light and dark themes; [ui/tools.js](ui/tools.js) is the Plugins & tools dialog, [ui/workers.js](ui/workers.js) the Digital workers card, [ui/models.js](ui/models.js) the model lists and the Models dialog, [ui/connect.js](ui/connect.js) the Connect other agents card, [ui/standin.js](ui/standin.js) the Stand-in card (with its queue and log) and its dialog, [ui/layout.js](ui/layout.js) the page's layout (collapsible, resizable and maximizable panes, collapsible cards and message box, tabs on phones, kept per browser), [ui/settings.js](ui/settings.js) the Settings page (its sections, `#settings/<section>` addresses, search and each setting's value and what it does), [ui/task-clear.js](ui/task-clear.js) picking finished plans and tasks in Tasks and clearing only those, [ui/task-ask-again.js](ui/task-ask-again.js) **Ask again** on a chat question's card in Tasks, [ui/plan-family.js](ui/plan-family.js) a plan's card with the runs that resume it inside (its summary, Resume… where it can do something, a pending automatic resume with Resume now), [ui/plan-graph.js](ui/plan-graph.js) [the plan graph](#the-plan-graph) (its drawing from the plan view's layout, its keys and table), [ui/plans-graph.js](ui/plans-graph.js) the graph of [the Plans view](#the-plans-view) worked out from the page's state (its plans, the arrows their waits make, the waits no plan will meet and the peers), [ui/plans-view.js](ui/plans-view.js) the Plans view's drawing (its cards, arrows and buttons, with the plan view's layout), [ui/plan-layout.js](ui/plan-layout.js) the layout of the plan view, with no drawing ([docs/plan-layout.md](docs/plan-layout.md)), [ui/plan-summary.js](ui/plan-summary.js) the summary strip over a running plan's graph ([docs/plan-summary.md](docs/plan-summary.md)), [ui/plan-timeline.js](ui/plan-timeline.js) the Timeline of a running plan's graph ([docs/plan-timeline.md](docs/plan-timeline.md)), [ui/plan-designer.js](ui/plan-designer.js) [editing a plan on its graph](#editing-a-plan-on-its-graph) (its text edits, side panel, undo and redo), [ui/m365.js](ui/m365.js) how the page words Microsoft 365 content (labels, counts, who answers a `@workiq` step), [ui/link.js](ui/link.js) how a tab reads a pasted link and exchanges it for a sign-in, [ui/repo-skill.js](ui/repo-skill.js) the Learn this repository dialog (drafting, the diff from the saved skill or the repository's, saving, the repository skill's pull request) and its offer after linking, and a linked repository's Development lessons dialog (its lessons by state, with their evidence, and their switch), [ui/repo-connect.js](ui/repo-connect.js) the [Connect a repository](#connect-a-repository) flow (its host's accounts, then each stage and its OK)
- [docs/ux-guidelines.md](docs/ux-guidelines.md): the UI's design guidelines and definition of done
- [e2e/](e2e) and [src/test_peers.rs](src/test_peers.rs): [the UX check](#the-ux-check): Playwright opens every screen of a test agent built from the tree (`e2e/agent/`: its stand-in peers, fake GitHub CLI and content) and measures overflow, rows, text size and word breaks (`e2e/ux/checks.mjs`) with axe; `src/test_peers.rs` is the test-only hook (`PROOFKIN_TEST_PEERS`, in a build with the `test-peers` feature) for its stand-in peers
- [docs/plan-layout.md](docs/plan-layout.md): the plan view's layout ([#1399](https://github.com/mcbelton/proofkin/issues/1399)): its parts, arrows, wrapped rows, folds and keys, and what it gives the drawing
- [docs/plan-view-data.md](docs/plan-view-data.md): what the web UI gets of a plan and its run for the plan view ([#1399](https://github.com/mcbelton/proofkin/issues/1399)): each step's kind, who runs it, its model and effort and where they come from, its peer, attempts, times, waits, checks, pull request and why it failed, and the plan's start, end and `wait:` lines
- [docs/plan-summary.md](docs/plan-summary.md): the plan view's summary strip ([#1399](https://github.com/mcbelton/proofkin/issues/1399)): a segment per step that goes to it, the counts by status, the running steps, the plan's `wait:` lines as chips, and when it started or how long it took
- [docs/plan-timeline.md](docs/plan-timeline.md): the plan view's Timeline ([#1399](https://github.com/mcbelton/proofkin/issues/1399)): a row per step grouped by part, bars from start to end or now by status, waits apart from work, the line for now, and what the steps not started wait for
- [docs/plan-table.md](docs/plan-table.md): the plan view's table ([#1399](https://github.com/mcbelton/proofkin/issues/1399)): its columns, step names kept whole, each step's model and effort as they resolve, its compact links, and its own scrolling box with the Step column kept in view
- [docs/vps.md](docs/vps.md): hosting a boss on a VPS under your domain with the container image
- [docs/troubleshooting.md](docs/troubleshooting.md): where to look when a plan step fails, stalls or is slow, what each message means, what to do when a worker runs short of disk space, and how to set up a Windows worker for faster builds
- [docs/housekeeping.md](docs/housekeeping.md), [src/housekeeping.rs](src/housekeeping.rs) and [src/agent/housekeeping.rs](src/agent/housekeeping.rs): what an agent's work keeps on disk (its worktrees and their build caches, its task branches, the model's session logs), what its housekeeping removes and when, what it never removes, the four limits only its owner sets, `proofkin worktrees --clean [--dry-run]`, and each peer's footprint and last cleanup on the Peers list
- [docs/avatars.md](docs/avatars.md) and [ui/avatars.js](ui/avatars.js): avatars, the corner mark that says what each agent is (the boss, another person's peer, a digital worker, a custom agent, a squad) and how the page knows, and the machine's mark beside the names of the agents on one machine
- [docs/ci-fix-logs.md](docs/ci-fix-logs.md) and [src/pulls/ci/excerpt.rs](src/pulls/ci/excerpt.rs): what a CI-fix round shows its model of CI: the failed check's whole log, or an excerpt of its first errors, each once, and its last lines; the whole log, and the text files of the run's small artifacts ([src/pulls/ci/artifacts.rs](src/pulls/ci/artifacts.rs)), it saves for the model to search, naming the artifacts and files it skipped; and that the model has no `gh` or GitHub credentials
- [docs/cancelled-checks.md](docs/cancelled-checks.md), [src/github/jobs.rs](src/github/jobs.rs) and [src/pulls/reruns.rs](src/pulls/reruns.rs): cancelled check runs ([#1717](https://github.com/mcbelton/proofkin/issues/1717)): the job a check run runs, directly or through a calling job; a cancelled run that another run of its job replaced counts for nothing, and one that none replaced holds the merge; the step re-runs its job once, saves the re-run on the pull request, and waits for a person, whose Retry re-runs it, if the re-run is cancelled too or GitHub refuses it
- [docs/skills.md](docs/skills.md): where skills live (built in, profile, plugin, a repository's `.proofkin/skills/`) and which one a step follows, and the development lessons proposed to a repository's development skill
- [docs/knowledge-sharing.md](docs/knowledge-sharing.md): the sharing scopes of knowledge topics and profile skills, the approval before sharing beyond them, delegated knowledge approvals, what a peer that gets them keeps, and the audit line of every share
- [docs/owner-decisions.md](docs/owner-decisions.md), [src/knowledge/decisions.rs](src/knowledge/decisions.rs), [src/ui/develop/remember.rs](src/ui/develop/remember.rs) and [src/ui/decisions.rs](src/ui/decisions.rs): your decisions (`owner-decisions`): the topic, who reads it first and why it stays private, a lead's `remember`, `update` and `forget`, which always ask you first, and your edits and deletes on the Knowledge page
- [docs/plan-conventions.md](docs/plan-conventions.md) and [src/plan/conventions.rs](src/plan/conventions.rs): a repository's plan conventions (`.proofkin/plan-conventions.md`), how the plan drafter applies them and how the plan check warns where a plan departs from them
- [docs/work-iq.md](docs/work-iq.md): the design for Microsoft 365 work context through Work IQ (being built, tracked in [#36](https://github.com/mcbelton/proofkin/issues/36))
- [docs/agent-factory.md](docs/agent-factory.md) and [docs/agent-factory/](docs/agent-factory): the design for the agent factory: agents described in plain words, evaluated, released signed and deployed as digital workers, with its spec, API contract, architecture, threat model and test plan (being built, tracked in [#175](https://github.com/mcbelton/proofkin/issues/175))
- [docs/stand-in.md](docs/stand-in.md): the design for the stand-in, which answers for you in Teams while you're away, labeled as AI, from the topics you choose, through Work IQ (designed, not built yet, tracked in [#824](https://github.com/mcbelton/proofkin/issues/824))
- [docs/from-an-idea.md](docs/from-an-idea.md): New from an idea, step by step: the peer or squad and where the work goes, a new repository on any worker, reviewers from your squads, choices flagged as they're made, the preview and stage 1's plan, then each stage's pull request and approval
- [scripts/p2p.ps1](scripts/p2p.ps1): doctor / build / test / demo / live-test helper
- [scripts/live_test.py](scripts/live_test.py): live internet test: 4 agents found by key, allowlist, 2 accounts, real Copilot
- [scripts/live_workiq.py](scripts/live_workiq.py): live Work IQ check against your tenant (`PROOFKIN_LIVE_WORKIQ=cli|hosted`): sign-in, doctor, the agents list, a `workiq=` step on real Copilot and an `@workiq` step, evidence and read-only audit; with `PROOFKIN_LIVE_WORKIQ_WRITES=1`, also a mail to your own address, a message in a Teams chat you name and your Teams status message, each read back and cleaned up (`--writes-only` for just those)
- [tests/](tests/): multi-agent (iroh on localhost), allowlist, delegation-rights, bridge and credential-isolation tests; [tests/fixtures/echo_mcp.py](tests/fixtures/echo_mcp.py) is a tiny MCP server and [tests/fixtures/plugin/](tests/fixtures/plugin) a Claude Code style plugin (a skill, an MCP server, a hook that must never run), [tests/fixtures/speckit/](tests/fixtures/speckit) and [tests/fixtures/openspec/](tests/fixtures/openspec) a Spec Kit feature and an OpenSpec change for the tests; [tests/connect.rs](tests/connect.rs) drives the MCP and A2A endpoints like other agents do
- [vendor/iroh/](vendor/iroh/): iroh 1.4.1 without its `cdylib` crate type (Windows GNU link fix)
- [vendor/mermaid/](vendor/mermaid/): Mermaid for the Documents view, pinned, with its license and how to update it (`VENDORED.md`)

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. The vendored iroh copy in [vendor/iroh/](vendor/iroh/) keeps its own
license (MIT OR Apache-2.0).
