# Install (no source code or Rust needed)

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
`proofkin.pdb`, for [stacks from a hung agent](troubleshooting.md#getting-a-stack-from-a-hung-agent). To
install a specific version on Windows, download `install.ps1` and run
`.\install.ps1 -Version v0.1.2` (Linux/macOS: `PROOFKIN_VERSION=v0.1.2 sh install.sh`).
To host a boss on a server under your own domain, use the container image instead:
[Host on a VPS](web-ui.md#host-on-a-vps-container-image).

Run `proofkin --upgrade` (or `proofkin --update`) to install the latest release.
`proofkin --upgrade 0.32.1` installs that version, even if it's older. The command
replaces the release binary in place after checking the download against `SHA256SUMS`
and its attestation of who built it (below).
If both the agent and its [sign-in service](internet-p2p.md#running-an-agent-unattended) are running,
the command asks the agent to restart through the service when idle; otherwise, a
running agent keeps the old version until you restart it. A boss restarts by itself this
way even with plans running, so you don't need to stop it. It waits only for the local work
a restart would lose: chat questions (also those to the digital workers it supervises),
plan drafts, Develop turns and the changes you approve for a lead, checks and tasks, and the
short sections of a web UI plan run
that save its record, post to GitHub or Azure Boards, merge or start a step. While the
restart waits, a new section waits up to 30 seconds before it starts, so sections that keep
starting can't hold the restart off; one that takes in a step's result or a sign-off that
came doesn't wait. A plan run that waits, for its steps on peers, CI, sign-offs or `wait:`,
doesn't hold up the restart: the run [goes on after it](plans.md#plan-resume), without posting a
comment, merging or starting a step a second time, or losing a step's result or a sign-off. A
sign-off you answer once the restart has begun is refused, as a notice to answer again
once the agent is back and asks again. A plan run that isn't kept for a restart, such as
a scheduled plan on an agent without its web UI, holds it up until the run ends. While the
restart waits, the agent takes no new chat questions (also to its digital workers), plan
drafts, Develop turns or approvals, tasks or checks: it answers at once that it is restarting in a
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
current version and say why in the feed. A version that an
[automatic release](releases.md#when-the-new-version-doesnt-work) deployed on this machine and
went back from is passed over, by `proofkin --upgrade` too; the feed or the command says why,
and a later version installs normally. A build from source cannot replace itself.
If the boss also has automatic peer upgrades on, after it restarts, its older peers
that allow it can follow it to the new release without checking GitHub themselves.

Release lookups use `GH_TOKEN`, then `GITHUB_TOKEN` if `GH_TOKEN` is unset or blank, then
no token. Without a token, GitHub allows 60 requests an hour per public IP address, and
every machine behind the same address (a cloud devbox's or an office's) shares them. When
that limit is used up, Proofkin asks the GitHub CLI for its sign-in: if `gh` is on `PATH`,
it runs `gh auth token --hostname github.com` without input, waits at most 10 seconds for it
(gh is [left to finish](repository-accounts.md#when-gh-renews-a-sign-in) after that), and looks
the release up once more with that token. The result then says *GitHub's limit on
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
([`trusted_root.json`](../src/upgrade/attestation/trusted_root.json), in Sigstore's own
format): its certificate authorities, transparency logs and timestamp authorities, each
with the period it is trusted for, and every time an attestation gives must fall inside
those periods. Like `gh attestation verify`, it accepts both kinds of log entry: a Rekor
v1 entry with the log's signed entry timestamp, and a Rekor v2 entry, whose inclusion proof
must lead to a checkpoint the log signed, with its time from an RFC 3161 timestamp that a
trusted timestamp authority signed. Upgrades check with the root built into the binary.
The code that takes up a newer root
([`tuf.rs`](../src/upgrade/attestation/tuf.rs)) accepts one only through a TUF repository, as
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
| Run Copilot tasks | Copilot CLI: `winget install GitHub.Copilot` (or `npm install -g @github/copilot`) and a GitHub account with Copilot. On Windows, Proofkin downloads [PowerShell 7, Node.js and Python](#the-tools-a-models-shell-needs-on-windows) itself if the machine lacks them |
| Sign agents in to GitHub accounts easily | GitHub CLI: `winget install GitHub.cli`, then `gh auth login` per account |
| Run Claude or Codex tasks | Node.js 18+, then `proofkin setup` (installs the Claude Agent SDK and Codex SDK into `~/.proofkin/bridge`; add `--registry <mirror>` if public npm is blocked) |
| Builds that run fast on a worker | `proofkin setup work-drive --profile <name>`, after `proofkin doctor --profile <name>` shows where its work folders cost the checks time: a Dev Drive on Windows, off `/mnt/` in WSL, out of Spotlight and Time Machine on macOS ([work drive](work-drive.md)) |
| Only delegate tasks to others | Nothing else |

**The tools a model's shell needs** ([#4895](https://github.com/mcbelton/proofkin/issues/4895)).
On Windows a Copilot model's shell is PowerShell 7 (`pwsh`), never Windows PowerShell 5.1.
`proofkin setup` and a worker's start download it, and Node.js and Python, when the machine has
none that will do ([when, where and how to turn it off](#the-tools-a-models-shell-needs-on-windows)).
Git and, for Rust work, the MSVC build tools and the Windows SDK stay the machine's own:
`proofkin doctor` says which are missing and what helps
([the lines](commands.md#doctor-and-the-tools-a-models-shell-needs)). `install.ps1` and the
start scripts still run in Windows PowerShell 5.1, as they start on a machine that may have
nothing else yet. Linux and macOS don't change: nothing is brought there, and their shell is the
one the machine has.

**3. Check, sign in, connect**

```powershell
proofkin doctor                                         # checks CLIs (Copilot's protocol too), the tools a model's shell needs as they answer in its sandbox (PowerShell 7, Node.js, Python, Git, Rust, MSVC, the Windows SDK), bridge, npx and Azure sign-in (for Azure Data Explorer and Microsoft Dev Box), the installs of the Dev Box MCP server the profiles offer or wake members' Dev Boxes with (Node.js 18+, the pinned version, its tools/list), internet relay, profiles, for each profile whether this machine is company-managed (and how it knows) and its Dev Box, and where each profile's worktrees, clones and toolchain caches are for this OS (a Dev Drive on Windows, /mnt/ in WSL, Spotlight and Time Machine on macOS, antivirus's share of the processors), and for each linked github.com repository whether the agent listens to its GitHub events (since when, and the events heard) or looks instead and why, with `gh extension install cli/gh-webhook` when gh has no webhook extension ([GitHub events](docs/github-events.md))
proofkin doctor --profile me                            # also the Rust toolchain of the folders whose checks run Cargo, the other tools folders' checks need (Node and its package managers, Python, Go, .NET, Java, make) with the versions their repositories ask for, each folder's git hook setup (pre-commit, husky, lefthook or a committed core.hooksPath folder, or none) with the hook tools and pre-commit hook environments it needs that this machine lacks and how to install them, Node and Playwright's browsers for e2e checks, the profile's relays, and GitHub's answers about its linked repositories (SSO, IP allow list, enterprise boundary); of the work folders, only this profile's
proofkin auth login copilot --profile me --gh-user <github-login>
proofkin start --profile me --repo <owner>/<repo> --check test="cargo test"   # links your repository with its checks, without questions
proofkin peers id --profile me                          # send your ticket to your peers
proofkin peers allow <their-ticket> --profile me [--delegate]
proofkin --name me --providers copilot --serve
proofkin --name me --providers copilot --serve --ui     # same, in a browser UI (light/dark)
```

See [Internet P2P](internet-p2p.md) for how peers find each other, [Web UI](web-ui.md) for the browser app, and
[Accounts and profiles](accounts-and-profiles.md) for sign-in options. A worker's checks build in
its profile's work folders, and `proofkin doctor` says what a bad place for them costs on your
OS and how to fix it ([what doctor says](doctor-work-folders.md)); `proofkin setup
work-drive --profile <name>` moves them where builds run fast ([work drive](work-drive.md)).
Building from source is described in the [development guide](develop.md).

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

### The tools a model's shell needs on Windows

On Windows a Copilot model's shell needs PowerShell 7.4 or later, installed for all users, and
Node.js 18 or later (issue #4895), and a Python that starts there (issue #4894). When the
machine has no such PowerShell, no Node.js on `PATH` or no such Python, Proofkin downloads its
own copy, one fixed release of each, and checks its SHA-256
([why it is safe to trust](security-model.md#the-shell-sandbox-full)), for you only and without
administrator rights:

- **When:** at `proofkin setup`, and each time an agent with `--serve` starts, so the first
  start after an upgrade brings the version the new release names. The agent serves meanwhile:
  without a PowerShell 7 it takes no Copilot step with a shell until the new one answers in the
  model's sandbox, and then takes them without a restart. `proofkin setup` prints each copy's
  size and folder, or why it
  failed; a serving agent prints the same in its terminal and tells its boss, whose Peers page
  shows it.
- **Where:** in `tools\powershell\<version>`, `tools\node\<version>` and
  `tools\python\<version>` beside the installed
  program (`%LOCALAPPDATA%\proofkin\bin\tools\…` with the installer's default folder), one copy
  for all profiles, each with its own license. After an upgrade an older version that will do is
  used until the new one is there, and goes once no run uses it. Where the machine has a Python of
  its own, an older copy of Python stays until that one started in the model's sandbox. Proofkin
  removes only versions it brought itself.
- **If a download fails,** the agent starts all the same and says why. When the reason may pass
  (no network, a broken, refused or blocked download, a busy folder), it tries again while it
  runs: after 5 minutes, then after twice as long each time, up to an hour, unless `bring_tools`
  is off by then. After a full disk or a folder it couldn't write, it tries once an hour, as each
  try may download the archive again. Otherwise, as after a wrong checksum, it tries at its next
  start. To do it yourself, use the command it prints:
  `winget install --id Microsoft.PowerShell -e --source winget --installer-type wix` for
  PowerShell (an install from the Microsoft Store or for one user won't do), or
  [nodejs.org](https://nodejs.org) for Node.js, or Python 3.11 or later installed for all users
  ([python.org](https://www.python.org/downloads/windows/), the installer's "Install for all
  users" option) for Python. A running agent finds a new PowerShell 7 or Python within
  a minute, and uses a new Python once it started in the sandbox; restart it after installing
  Node.js, as it keeps the `PATH` it started with.
- **To turn it off:** `proofkin setup --no-tools` for that command, and **Settings › This agent ›
  Tools for models' shell** for the agent's starts
  ([`bring_tools`](settings.md#bringing-the-tools-a-models-shell-needs-bring_tools)). A digital
  worker also follows its owner's profile.

Your own install always comes first, and then nothing is downloaded; nor is anything on Linux
and macOS. That holds for a Node.js older than 18 too: your repositories may need that very
version, so it stays the one in the shell, and its line says that it is too old. Python is the
exception: see below.

#### Python

A model's shell has both `python` and `python3`. Proofkin picks, in this order:

1. **Python 3.11 or later installed for all users** (in a folder of `%ProgramFiles%`) that starts
   in the model's sandbox.
2. **Otherwise Proofkin's own copy:** CPython 3.13.18 from
   [python-build-standalone](https://github.com/astral-sh/python-build-standalone) release
   20261215, the `x86_64` or `aarch64` build for your machine, a build that runs from its folder
   without an installer. It is fixed in the release you run, with its SHA-256, and checked like the
   other tools ([why it is safe to trust](security-model.md#the-shell-sandbox-full)).

An install for one user (`%LOCALAPPDATA%`) and the Microsoft Store's shortcut in `WindowsApps`
never count: the sandbox may not start them, and `python` on `PATH` may find that shortcut first.
The shell's `PATH` puts the chosen Python before it. A Python that hangs in two checks in a row,
where other tools answer, comes after the others for an hour, and is then tried again. Where it is
the only one, Proofkin brings its copy meanwhile.

Python for Windows has no `python3`, so Proofkin makes one in `tools\python3` beside the program,
or in `%LOCALAPPDATA%\proofkin\tools\python3` where it can't write there. It is the launcher that
Python's own `venv` module puts in a virtual environment, or two small scripts for a Python without
that module or whose launcher is a link to another folder. A `python3.exe` beside the chosen Python
is used only if it is the same program, not a link to one in another folder.

- **What it is for:** the standard library only, such as running a script the model wrote to a
  file. There is no `pip install`, as the sandbox has no network. Proofkin doesn't set up
  project packages or virtual environments.
- **The sandbox:** may read and run the chosen Python's own folder, and that of the `python3` made
  for it, never write them. A folder with a home folder's credential store at its top is never
  used. Proofkin doesn't look for stores deeper in it, so keep no credentials there.
  The command check lets that program through by its full path, and no other file in its folder.
- **Your own Python stays** where it was on the `PATH` of what runs outside the sandbox: your MCP
  servers and the checks, also those a model runs while it works. They keep your `PYTHONHOME` too.
  The model's shell doesn't get it, as the chosen Python wouldn't start with another one's library.
- **What doctor says:** `proofkin doctor` and a worker's **Details** on the Peers page list Python
  with the other tools. It is OK only when both `python` and `python3` run the chosen one. A Python
  in a user's folders shows as `MISS`, or as replaced by Proofkin's copy, never as OK.
- **When there is none** (no download yet, or it failed), or the chosen one hangs, doesn't start or
  is gone, the model is told once, at the start:
  *Python can't run in your shell here; use PowerShell 7*.

**Licenses.** CPython is under the [Python Software Foundation License Version
2](https://docs.python.org/3/license.html#psf-license). The standalone distribution bundles other
components, such as OpenSSL, SQLite, zlib and Tcl/Tk, each under its own license; the
[python-build-standalone documentation](https://gregoryszorc.com/docs/python-build-standalone/main/)
explains them, and the license files that come with the copy stay in its folder. The project's
own build scripts are under the
[MPL-2.0](https://github.com/astral-sh/python-build-standalone/blob/main/LICENSE).

Claude and Codex tasks still need a Node.js and npm of your own, on `PATH`:
`proofkin setup` installs their bridge after the tools, so on a machine without npm it ends with
an error though the tools are there. Codex runs its commands in its own sandbox and picks its
shell itself; Proofkin doesn't check which.
