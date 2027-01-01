# Versions per project: every repository gets its own toolchain

**This is a design, not what Proofkin does today.** It says what is to be built for
[#5034](https://github.com/mcbelton/proofkin/issues/5034), and each part's issue says when it is
done. A step that builds a part follows the decisions here. One that has to differ changes this
page in the same pull request, and says why. What it says of today's code was read on `main` at
`a688d35c` (2027-01-01).

## The problem

One worker machine works on many repositories, and on several projects in one repository. Each project needs its own versions of Node.js, Python, .NET and so on. Today a worker has one Node.js and one Python: whatever its machine has on `PATH`. Proofkin can *say* that a version is wrong ([#1154](https://github.com/mcbelton/proofkin/issues/1154)), but a person has to install the right one. Two projects that need two versions can't both be right on one machine.

**The example this design is checked against.** All of it runs on one machine, several steps at once:

| Folder | What it is | What it needs |
|---|---|---|
| `acme/suite`: `plugins/` | C# for .NET Framework 4.6.2 and 4.8, signed assemblies | Windows, MSBuild, targeting packs |
| `acme/suite`: `platform/` | C# services on .NET 8, one on .NET 10 | `global.json`, a private NuGet feed |
| `acme/suite`: `web/` | TypeScript | Node 20, pnpm by `packageManager`, a private npm registry |
| `acme/suite`: `runtime/` | an AI service, and a tool beside it | Python 3.11 with native packages, Python 3.13; better on Linux |
| `acme/site` | a web site | Node 24 |
| Proofkin's own repository | Rust | Rust stable |

## What the owner will notice

- Link a repository, and its versions are simply there: for the model's shell, the checks, review rounds and CI fixes.
- A step in `web/` runs Node 20 while a step in `acme/site` runs Node 24, on the same machine, at the same time. In one step, `web/` and `runtime/` each get their own.
- Nothing is installed in the machine itself. No administrator, no `PATH` to edit.
- The repository's page says: *web: Node.js 20.20.2, from `web/.nvmrc`*. It can be changed there.
- A step that no worker can do says what is missing and how to get it, before its model starts.
- A step's signed record says which versions it ran with.

## What there is today

| Part | File | What it does | What is missing |
|---|---|---|---|
| The table of tools | `src/llm/policy/tools.rs` (`TOOLS`) | PowerShell 7, Node.js, Git, Rust, MSVC, Windows SDK: how each is found, its sandbox folders, what goes first on `PATH`. Two are *brought* ([#4895](https://github.com/mcbelton/proofkin/issues/4895)) | One version of each, for the whole machine. Windows only |
| Bringing a tool | `src/brought_tools.rs`, `brought_tools/missing.rs` | Downloads over HTTPS, checks a SHA-256 that is fixed in the release, unpacks beside the place and renames, locks a version while it is used | Zip only, held in memory, at most 256 MiB (the .NET 10 SDK for Windows is 290 MiB). `remove_older` removes each unused version older than the release's own, so a Node 20 in `tools/node/` would go at the next start |
| When it is brought | `src/workers/tools.rs`, `src/setup.rs` | At `proofkin setup` and a worker's start; `bring_tools` turns it off | Not for a repository or a step |
| Version files | `src/check_tools.rs` (`wanted`) | Reads `engines`, `.nvmrc`, `requires-python`, `.python-version`, `go.mod`, `global.json` | Only in the shared folder's top. Not `.node-version`, the version in `packageManager`, `TargetFramework`, `.java-version`, `.tool-versions`, `mise.toml`. It compares; it doesn't choose a version |
| Proposed checks | `src/check_detect.rs` ([#1152](https://github.com/mcbelton/proofkin/issues/1152)) | `npm ci && npm test`, `dotnet test`, and CI's steps with `cd web && …` | Project folders below the top, other than through CI and .NET |
| Running a check | `src/evidence.rs` (`run_check_command`) | One place that starts every check: steps, rounds, `run_check`, e2e, try | It gets the worker's own `PATH`. Checks run beside the sandbox, with the owner's rights |
| The model's shell | `src/llm/copilot.rs`, `copilot/cli.rs` (`shell_env`), `copilot/renewal.rs` | The sandbox's grants are per session; `PATH` is fixed when the Copilot CLI starts | One CLI serves all of an agent's steps, so they all share one `PATH` |
| A shell without a model | `src/llm/copilot/step_shell.rs`, `src/tool_check.rs` | Runs a command in a step's sandbox, signed in as nobody | Used only to ask versions |
| Claude and Codex | `src/llm/bridge.rs`, `bridge/index.mjs` | One Node process runs all tasks; `query()` takes an `env` | The same `PATH` for all |
| Our own sandbox runner | `src/hooks_check.rs` (`isolation`) | Bubblewrap on Linux, Seatbelt on macOS, for commit hooks | None on Windows |
| Build caches | `src/worktree.rs` (`root_caches_in`) | Keeps `node_modules`, `.venv`, `target` between worktrees | Only at the worktree's top: `web/node_modules` is lost. They aren't tied to a tool's version |
| Cleaning | `src/housekeeping.rs` | Session logs, branches, caches, by the owner's limits | Tools |
| Placement | `src/plan/placement.rs`, `plan/checking.rs`, `protocol.rs` (`ShareTool`) | Passes over a member whose tools fail a step's checks | It can't know that a worker could *bring* one. `os=` is only a warning (`src/plan/os_runs.rs`) |
| Evidence | `src/evidence.rs`, `src/toolchain.rs` | The Rust versions of each check | Not signed, and only Rust |
| Machine and drive | `src/work_drive.rs`, `src/work_folders.rs`, `src/machine_link.rs`, `src/device.rs` | Moves caches to a Dev Drive; counts a WSL agent with its Windows host; knows a company-managed machine | The tools folder isn't moved |

**Being built or open:** [#4894](https://github.com/mcbelton/proofkin/issues/4894) brings one Python 3.13 on Windows. [#5023](https://github.com/mcbelton/proofkin/issues/5023) makes a virtual environment per worktree. [#4922](https://github.com/mcbelton/proofkin/issues/4922) improves the move of the caches. This design builds on all three.

## How it works

```mermaid
flowchart TD
    A["A step's worktree"] --> B["Find its project folders"]
    B --> C["For each folder: the nearest version file, upward to the repository's top"]
    O["The owner's own choice for a folder"] --> C
    T[".proofkin/tools.toml on the base branch: needs no other file can say"] --> C
    C --> D{"Is an exact version named?"}
    D -- yes --> F["Exact version"]
    D -- "a range" --> E["Catalogue in this release: newest patch of the lowest supported line"]
    D -- none --> M["The machine's own, else the release's default"]
    E --> F
    M --> F
    F --> G["Toolset: exact versions per folder, with an id"]
    G --> H{"Is each tool here?"}
    H -- "the machine has exactly it" --> L["Use the machine's"]
    H -- "in the store" --> S["Hold it for the run"]
    H -- "in the catalogue" --> R["Bring it, check its hash"] --> S
    H -- "can't be brought" --> N["Say what is missing and what helps; another worker takes the step"]
    L --> P["Launchers first on PATH; grants: read and run"]
    S --> P
    P --> Q["Model's shell, checks, rounds, CI fixes, app under test"]
    Q --> V["Signed evidence names the toolset"]
```

## Decisions

### 1. Where the versions come from

**The repository's own files, per folder; the nearest folder upward wins.** People and CI already use them, so nobody writes anything for Proofkin. The search stops at the repository's top and follows no link.

Within one folder, the first file in this order wins:

| Tool | Files, in order |
|---|---|
| Node.js | `.nvmrc`, `.node-version`, `package.json` `devEngines.runtime`, `.tool-versions`, `mise.toml`, `engines.node` |
| npm, pnpm, Yarn | `packageManager`, `devEngines.packageManager`, `engines.<name>`, else the lockfile's manager |
| Python | `.python-version`, `.tool-versions`, `mise.toml`, `requires-python` |
| .NET | `global.json`, else `TargetFramework(s)` in the project files and `Directory.Build.props` |
| Rust | `rust-toolchain.toml`, `rust-toolchain` (read by rustup, as today), `rust-version` as the minimum |
| Go | `go.mod` and `go.work`: `toolchain`, else `go` |
| Java | `.java-version`, `.tool-versions`, `mise.toml` |

- **A full version** is taken as it is. `20` or `3.11` means the newest patch of that line.
- **A range** (`>=20`, `>=3.11,<4`) gives the newest patch of the *lowest line it allows that is still supported*; if none is supported, of the lowest it allows. Reason: the project says it works there, native packages have builds for it, and the answer doesn't jump when a new major version appears. mise makes the same point: `engines.node` says what a package is compatible with, not what to develop with ([mise](https://mise.jdx.dev/lang/node.html)).
- **`global.json`** follows its own `rollForward` rules ([.NET](https://learn.microsoft.com/en-us/dotnet/core/tools/global-json)). Without it, the SDK is the newest of the highest target framework's line, with the runtimes of the lower ones.
- **Two files disagree:** the first in the order is used, and doctor and the repository's page say so: *`.nvmrc` says 18, `engines.node` asks for 20 or later; Proofkin uses 18*. Reason: CI would do the same, and a step that doesn't run helps nobody.
- **No file:** the machine's own, as today. If there is none, the release's default (Node.js 26 and Python 3.13 now).
- From `mise.toml` and `.tool-versions` only plain versions of the tools in our table are read. Their tasks, hooks, environment, templates and plugin addresses are never run or read.

**One small file of our own, for what these can't say:** `.proofkin/tools.toml`.

```toml
[folder."plugins"]
os = ["windows"]
needs = ["visual-studio-build-tools", "dotnet-framework-targeting-pack 4.6.2"]

[folder."runtime"]
os = ["linux"]
needs = ["system-package libgomp1"]

[folder."runtime/tool"]
python = "3.13"
```

- It names needs from a fixed list, never a command or an address.
- It is in `.proofkin/`, so today's rule holds: a step changes it only when its plan step names it. Its `os` and `needs` are read from the **base branch**, never from the step's own change, as the commit hooks are (`src/hooks_check.rs`).
- **The owner's own choice** for a folder, made on the repository's page or with the CLI, wins over every file. It is kept in the agent's settings, goes to the workers that share the repository, and is shown as the owner's.

### 2. One resolver, one lock

One module, `src/toolsets.rs`, turns a checkout into a **toolset**: for each project folder, the exact version of each tool, the file that asked and what it said. Everything uses it: the model's shell, the step's checks, `run_check`, review rounds, CI fixes, Try checks, end-to-end tests and the app they start, and doctor.

- It is resolved when the worktree is ready, before the model starts, and **again before the checks**, on the files as they are then. A step that changes `.nvmrc` from 20 to 22 is checked with 22. Its model's shell gets 22 from its next attempt.
- The id is a SHA-256 of the sorted content. The same files and the same Proofkin release give the same id on every machine.
- It is **recorded in the signed evidence**. Today's Rust versions aren't signed, because an older boss would drop the field and then fail to verify the record. So the boss says in the task that it knows the field, as `skips_unaffected` does today (`src/llm/mod.rs`); only then is it signed.

**How a command finds its version: launchers.** A small program named `node`, `npm`, `pnpm`, `python`, `dotnet` and so on stands first on `PATH`. It looks at the folder it is started in, finds that folder's version in the step's toolset, and starts the real program with the same arguments.

- Reason: one Copilot CLI serves several steps and its `PATH` is fixed, so a list of folders on `PATH` can't differ per step. And one step may work in `runtime/` (Python 3.11) and `runtime/tool/` (Python 3.13). mise, Volta and rustup solve it the same way ([shims](https://mise.jdx.dev/dev-tools/shims.html)).
- `cd web && pnpm test && cd ../runtime && pytest` simply works. Nobody has to guess a check's folder from its text.
- The step's toolset id is set in front of each of its commands, as its temp folder is today (`copilot/permissions.rs`). It is an id, not a path.
- A launcher never downloads, and never falls back to another version. If the toolset has none, it says so and ends with an error.
- It also turns off the tools' own downloads (`GOTOOLCHAIN=local`, `UV_PYTHON_DOWNLOADS=never`, Corepack's network), as `check_tools.rs` does when it asks versions.
- It is a small second program in the release, not `proofkin` itself: a build starts `node` hundreds of times.

### 3. A store of tools on the machine

```text
<tools>/                          beside the installed program, as today; or PROOFKIN_TOOLS_DIR (new)
  powershell/7.7.1/               as today: the release's own copies
  node/26.15.1/                   as today
  projects/                       new: what repositories ask for
    node/20.20.2/                 unpacked, read-only
    node/20.20.2.lock             held, shared, by every run that uses it
    node/20.20.2.json             its hash, its files with their hashes, last used, used for
    python/3.11.18/
    dotnet/10.0.405+8.0.34/       one SDK with the older runtimes its projects need
    pnpm/10.15.0/
    sets/<toolset id>.json        where each tool of a toolset is on this machine
  launchers/<release>/            node, npm, pnpm, python, dotnet, …
```

- **Side by side, one copy per machine account**, shared by all its workers and profiles, run by many steps at once.
- **A folder of its own, `projects/`**, because `remove_older` of today's releases removes old versions in `tools/node/`. An older Proofkin on the same machine never looks in `projects/`.
- **Brought once.** The locks, the unpacking beside the place and the rename are those of `src/brought_tools.rs`. A second step waits for the first one's download.
- **Streamed to a file** and hashed while it comes, not held in memory; up to 1 GiB. Links in an archive are allowed only inside it (Node.js and Python for Linux have some).
- **Kept as it was.** Files are read-only, and their hashes are checked when an agent first uses a version after its start. Checks run beside the sandbox with the owner's rights, so one could write there; a changed copy is thrown away and brought again.
- **.NET** is one folder per combination. Its archives are made to be unpacked over each other, and `dotnet` needs its SDKs and runtimes in one place.
- **The machine's own is used when it is exactly that version** and can start in the sandbox. If a version can't be brought, a machine's own that meets the range is used, and the record says so.
- **Cleaning:** housekeeping removes a version that nothing holds and nothing used for 30 days. Above a limit (default 20 GB, the owner's setting) the least recently used go first. Under the disk floor nothing new is brought.
- **Dev Drive:** `proofkin setup work-drive` sets `PROOFKIN_TOOLS_DIR` to `<drive>:\proofkin\tools`, as it does for its other caches. Nothing is copied: versions come again when asked for. The store is never behind a link, so [#4922](https://github.com/mcbelton/proofkin/issues/4922)'s junctions don't cover it.

### 4. Trust

**A file in a repository may choose a version, never an address.** It can come from a stranger's pull request.

**The catalogue is part of the release.** Each release of Proofkin carries a list: tool, version, system, address, hash, end of support. A worker reads no index from the internet. uv does the same: *"The available Python versions are frozen for each uv release"* ([uv](https://docs.astral.sh/uv/concepts/python-versions/)).

- It keeps today's promise that everything Proofkin brings is fixed in its release with its hash.
- The same range gives the same version on every worker with that release, also offline.
- A mirror needs no trust: its files must have the catalogue's hashes.
- A script makes the list from the official indexes, and checks their signatures there, once, where `gpg` and `gh attestation` exist. Its change is reviewed in a pull request like any other. It leaves out a version younger than 3 days, unless its project marks it as a security release; mise waits 24 hours ([mise](https://mise.jdx.dev/security.html)).
- The price: a version that is newer than the release isn't there. If the machine has it, that one is used. Else the worker says *This release of Proofkin doesn't know Node.js 24.99.0 yet: upgrade Proofkin, or install it on the machine*. Releases are frequent, so this is rare.

| What | Who decides | Limits |
|---|---|---|
| A version from a repository's file | Anyone who can change the file | Only a version in the catalogue. A checkout may bring at most 5 that its base branch doesn't ask for. An old version is allowed, and named as out of support |
| A tool's address | The Proofkin release | Official hosts only, HTTPS at every redirect, hash checked before it is unpacked |
| `os` and `needs` in `.proofkin/tools.toml` | Who can merge to the base branch | A fixed list of names. Nothing is installed for them |
| Bringing tools at all | The worker's owner: `bring_tools`, on by default as today | On a **company-managed machine** the owner says yes once for project tools, and sees the hosts first |
| A mirror, `tools_mirror` | The worker's owner | HTTPS. Hashes stay the catalogue's |
| A package registry other than the public ones | The owner, once per repository and host | Shown with the file that names it. Before the yes, nothing is asked of it |
| A sign-in to a private feed | The owner, per feed | Kept as a repository's account is today. Only the fetch gets it |
| Package install scripts | The package manager's own rules (npm 12 and pnpm run only those the project allows) | Only in the sandbox, without network or sign-in |
| Something for the whole machine (Visual Studio, `apt`, Xcode) | A person | Proofkin names the command and never runs it |

- **Offline:** what is in the store works. For the rest the step goes to another worker, or waits with the reason.
- **A proxy** is used as the machine's settings say. A blocked download names the host to allow, as today.

### 5. Packages per project

**Packages are restored before the model starts, in two parts that never mix:**

1. **Fetch: network, and the sign-in if needed, but no code of the repository or of a package.** It runs beside the sandbox, in an empty folder with only the lockfile and the manifest, and a configuration that Proofkin writes. The repository's `.npmrc`, `.yarnrc.yml`, `.pnpmfile`, `NuGet.config` and project files aren't there, because they can run code or send the sign-in elsewhere. It fills the worker's package cache.
   **Which registry a package comes from is read from those files as data:** Proofkin's own parser takes only the lines that name a registry or a package source (`registry` and `@scope:registry` in `.npmrc`, `npmRegistryServer` and `npmScopes` in `.yarnrc.yml`, `packageSources` and `packageSourceMapping` in `NuGet.config`, `index-url` and `extra-index-url` of pip, `[[tool.uv.index]]`), and the hosts the lockfile names. Each must be an `https` address whose host the owner approved; then it is written into the generated configuration. Nothing else of the files is: no token or password, variable, proxy, plugin, script, hook or path. One that names a registry in another way (a variable, a file it includes) is named in the step's reason, and nothing is fetched.
2. **Install: code may run, but no network and no sign-in.** It runs in the step's sandbox, in the worktree, from that cache.

| Manager | Fetch | Install, in the sandbox |
|---|---|---|
| npm | `npm ci --ignore-scripts` in the empty folder | `npm ci --offline` |
| pnpm | `pnpm fetch`, which needs only the lockfile ([pnpm](https://pnpm.io/cli/fetch)) | `pnpm install --offline --frozen-lockfile` |
| Yarn | classic: as npm; newer ones: with the catalogue's Yarn, not the one in the repository | `--offline` or `--immutable` from the cache |
| pip, uv | wheels only: `pip download --only-binary :all:`, or from uv's lock | the worktree's `.venv` ([#5023](https://github.com/mcbelton/proofkin/issues/5023)), `--no-index` |
| NuGet | a project that Proofkin writes, with the list of packages | `dotnet restore` from the local packages folder |
| Cargo, Go | `cargo fetch --locked`, `go mod download` | the build itself, offline |

- **NuGet needs one more part before its fetch.** A .NET project file is a program: reading it runs code. So the sandbox first reads the list of packages without network (`dotnet msbuild -getItem:PackageReference`, [MSBuild 17.8 and later](https://learn.microsoft.com/en-us/visualstudio/msbuild/evaluate-items-and-properties)), or takes it from `packages.lock.json`. Then Proofkin's own project fetches them.
- **Nothing is fetched twice.** The package caches are the worker's own, where `work_folders.rs` finds them, also on the Dev Drive. They are shared, and the managers check each package by its hash.
- **What was installed is kept** between worktrees, in nested folders too, with a stamp: lockfile hash, tool versions, system. Another stamp installs again. A native module built for Node 20 is never used with Node 24.
- **Checks keep their text.** A check that begins with `npm ci` has that part skipped when Proofkin has just done it, and the record says so. So a worker on an older release runs the same check as before.
- **A package without a ready build** (a Python source package) is named: *acme-native 1.2 has no wheel for Python 3.13 on Windows; it has one on Linux*. Building packages from source is later.
- **A failed restore** ends the step before its model starts, with the manager's last lines, and without using an attempt.

```mermaid
sequenceDiagram
    participant W as Worker
    participant K as OS credential store, gh or az
    participant F as Fetch, beside the sandbox
    participant P as Private feed
    participant C as Package cache
    participant S as Sandbox, no network
    W->>W: Read lockfile and manifest as data, list their hosts
    alt a host the owner hasn't approved
        W-->>W: Stop: name the host and the file, ask the owner
    else all approved
        W->>K: Get the sign-in for this feed
        K-->>W: Token, in memory only
        W->>F: Empty folder with lockfile, manifest and Proofkin's config. Token in this process's environment only
        F->>P: Get the packages over HTTPS
        P-->>F: Packages
        F->>C: Store them, checked by hash
        F-->>W: Ended. Its output is redacted
        W->>W: Drop the token, remove the folder
        W->>S: Install offline from the cache, in the worktree
        S->>C: Read only
        S-->>W: Installed, stamped with lockfile and toolset
    end
```

**Private feeds.** The repository's files say which feeds there are. The owner approves each once, and says which sign-in it uses: one the machine has (`gh`, `az`) or a token in the OS credential store. These are the kinds a repository's account has today (`src/repo_account.rs`). The token is in the environment of the fetch process alone. It is never in a file, a command line, the worktree, a log, the evidence or a message to another peer. Where the owner's own settings name a mirror of a public registry, the fetch uses that mirror.

### 6. The sandbox on each system

| | Windows | Linux | WSL 2 on Windows | macOS |
|---|---|---|---|---|
| Model's shell | Copilot: ProcessContainer. Claude: its own, as a low-rights user | Bubblewrap | As Linux: a worker of its own in WSL | Seatbelt |
| Package install | The Copilot CLI's sandbox, through `step_shell.rs` | The same, else our Bubblewrap runner from `hooks_check.rs` | As Linux | The same, else our Seatbelt runner |
| Tools brought | Yes | Yes, for glibc | Yes, into the distribution's own file system | Yes |
| Grants added | Launchers, and the folders of this step's toolset: read and run | The same, named although the sandbox may read them already | As Linux | As Linux |
| Only here | .NET Framework, MSBuild, MSVC | System packages by `apt` and the like | | Xcode |
| No sandbox on the host | No shell and no install scripts, as today. Said on the card | The same | The same | The same |

- **Grants are per step.** A step in `web/` may run Node 20 and pnpm. It can't even read `acme/site`'s Node 24.
- No grant is, holds or lies in a credential folder (`RustToolchain::granted` checks it, for these too). The store's lock files and `sets/` of other steps aren't granted.
- **Linux on a Windows machine is a worker of its own in WSL.** An agent in WSL works today, and is already counted with its Windows host ([WSL and its host](wsl-host.md)). What is new is one command, `proofkin setup wsl-worker`, that makes it, and placement that knows it is there. Reason: it is a real Linux, with a Linux sandbox, its own fast file system and its own signed evidence. If the Windows worker ran Linux commands through `wsl.exe` instead, the work would cross two file systems and leave the Windows sandbox.
- **Containers are later, not in this issue.** An image is an address with code in it, so it needs trust rules of its own. The container service's socket gives full rights on the machine, and a sandbox inside a container often can't start. Nothing here blocks it: a container would be one more place a toolset runs in.

### 7. What can't be brought

Visual Studio Build Tools, .NET Framework targeting packs, the Windows SDK, Xcode, GPU drivers and system packages need an installer, an administrator or a license. Proofkin **finds them, checks them, names them, and places the step on a worker that has them**.

- .NET Framework: a target framework such as `net462` or `net48` becomes a need by itself, without `tools.toml`. MSBuild is found with `vswhere`; the targeting pack by its folder in `Reference Assemblies`.
- The sentence has the help in it: *plugins needs the .NET Framework 4.6.2 targeting pack. w2 doesn't have it: add the component `Microsoft.Net.Component.4.6.2.TargetingPack` in the Visual Studio Installer.*
- The sandbox gets read and run on exactly those folders, as MSVC's are granted today.

### 8. Placement

**A worker says what it has and what it can bring. A step says what it needs.**

- For each shared folder, the worker resolves the toolset of the default branch and tells its boss a line per need: folder, tool, version, from which file, and **here**, **can bring** or **can't**, with why and what helps. This extends `ShareTool` in `src/protocol.rs`.
- A step needs what its checks need, and what the folders need that it names as changed. Its `os=` and the folder's `os` count too: from now on `os=` places a step, where today it only warns.
- Order: a member that has everything here, then one that can bring it, then one that doesn't say. A member that can't is passed over. Load, budget and the other rules stay.
- **No step is refused without a sentence.** When no member can do it, the step waits, and its card says for each member what is missing and the one thing that helps.
- **A plan whose steps need two systems** is normal: the plan check says it, and each step goes where it can run.
- **Workers on an older release** report no lines. They count as today, after those that do. A step with an `os` still looks at their system. A step with a `needs` doesn't go to one. Its result says *versions not recorded*.

```mermaid
sequenceDiagram
    participant B as Boss
    participant W as Worker
    participant T as Store
    participant X as Sandbox
    W->>B: Per folder: Node 20.20.2 here, Python 3.11.18 can bring
    B->>B: The step needs web and runtime: this worker can
    B->>W: Task, and "I can read toolsets in evidence"
    W->>W: Make the worktree, resolve the toolset
    W->>T: Hold Node 20.20.2, bring Python 3.11.18
    T-->>W: Checked, held for this run
    W->>X: Install the packages offline
    W->>X: Model's shell: launchers first on PATH, grants for this toolset
    X-->>W: The change
    W->>W: Resolve again on the changed files
    W->>W: Run the checks through the launchers
    W-->>B: Result, and signed evidence with the toolset
    W->>T: Let go
```

### 9. Speed

| | First time on a machine | Later |
|---|---|---|
| Resolve a repository | under 0.5 s | the same |
| Node.js 20 | 29 MiB on Windows, 45 MiB on Linux: 3 to 4 s at 100 Mbit/s, and unpacking | a lock, under 50 ms |
| Python 3.11 | 47 MiB: 4 s, and unpacking | the same |
| .NET 10 SDK | 290 MiB on Windows, 232 MiB on Linux: 20 to 25 s, and unpacking | the same |
| Packages | as long as the project's own install takes | same lockfile and versions: nothing |
| A launcher | | target: under 30 ms more per start on Windows |

The sizes are from the official servers. The download times are calculated, not measured. Each child measures its own part.

**Warm-up:** when a repository is linked or connected, and when its version files change on the default branch, each worker brings the tools and fetches the packages in the background, at low priority. So the first step usually waits for nothing. A step that does wait says so: *bringing .NET SDK 10.0.405 (290 MiB)*.

### 10. The owner's view

- **The repository's page** (Settings › GitHub and the tracker): a **Versions** list, one line a folder: *web: Node.js 20.20.2, pnpm 10.15.0, from `web/.nvmrc` and `web/package.json`*. **Change** sets the owner's own choice, **Undo** takes it back. Feeds that wait for a yes are here too.
- **Peers › Details:** under each repository, each tool as **Here**, **Can be brought**, **Being brought** or **Missing**, with what helps.
- **A step's card**, one line: *Node.js 20.20.2, Python 3.11.18*. The evidence has the rest.
- **Doctor:** one line per folder and tool, with its file. **Setup:** what the store holds and its size.
- **CLI,** new: under `proofkin repo`, a command `tools` for a repository (shows its versions, `--set web node=22`, `--clear`); and one for the store (lists it, brings, removes and verifies a version).
- The words are *version*, *tool* and *folder*. "Toolset" and "launcher" stay in the docs for developers.

### 11. Moving over

- **The table `TOOLS` stays** for what the *shell itself* needs: PowerShell 7, Git, and a default Node.js and Python. Its rows for Rust, MSVC and the Windows SDK stay as they are.
- A folder without a version file behaves as today. Nobody has to change a repository.
- Where a folder names a version, the launchers stand right after PowerShell 7 on `PATH`, before the machine's Node.js that `path_with_real_node` puts there today.
- **[#4894](https://github.com/mcbelton/proofkin/issues/4894) isn't wasted:** its tar.gz unpacking, its archive rules, its grant and its command check are used for every Python version. Its one fixed version becomes the default.
- **[#5023](https://github.com/mcbelton/proofkin/issues/5023) isn't wasted:** it makes the environment, proposes the commands and says what failed. This design later gives it the folder's Python, and moves its download into the fetch part.
- `bring_tools` off means: no project tools either. `check_tools.rs` keeps asking versions of what isn't in the store.
- One setting, `project_tools`, turns all of it off for an agent. Off is exactly today. It is off by default until phase 1 has landed whole, then on.

### 12. Not part of it

- Containers and dev container files.
- Cross builds, and machines other than x64 and ARM64. Linux with musl.
- Installing anything for the whole machine.
- Databases and other services a test needs.
- Running checks in a sandbox. They run beside it today, and still will. This design gives them the right versions and their packages, no more.
- Signing certificates for release builds.
- Ruby, PHP, Swift, Bun, Deno, Conda. The catalogue is made so that they can follow.
- Package updates and vulnerability scans.

### Why not simply use mise, proto or Volta?

**Proofkin doesn't use one, and reads their files.**

- **Volta** says of itself that it is unmaintained, and recommends mise ([Volta](https://github.com/volta-cli/volta)).
- **mise** is the best of them. But its config can run code (tasks, hooks, templates), so a stranger's `mise.toml` needs a trust step. Its sandbox is for Linux and macOS only, its .NET and packages side wouldn't fit our grants, and its shims may fall back to another version ([mise security](https://mise.jdx.dev/security.html)). We would still need our own resolver for evidence and placement, our own grants and our own store rules.
- **proto** is close to it ([proto](https://moonrepo.dev/docs/proto)), with plugins that add tools from elsewhere. It too would be a second tool to bring, check and keep in step with our sandbox.
- What we need of them is small: download, check, unpack, pick by folder. Most of it is in `src/brought_tools.rs` already.
- **uv** is different: where a project has `uv.lock`, uv is one of the tools Proofkin brings.

## The tools

| Tool | Official source and its hash | Brought or found | Sandbox: read and run |
|---|---|---|---|
| Node.js 18 and later, with npm | [nodejs.org/dist](https://nodejs.org/dist/index.json): SHA-256, list signed with PGP ([how](https://github.com/nodejs/node#verifying-binaries)) | Brought | Its folder |
| pnpm, Yarn | The npm registry: SHA-512, signed by the registry. A hash in `packageManager` must match too. Corepack isn't used: Node.js 25 and later come without it | Brought | Its folder |
| Python 3.11 and later | [python-build-standalone](https://github.com/astral-sh/python-build-standalone): `SHA256SUMS`, GitHub attestation. It is made to run from any folder; what python.org has for Windows is installers and a cut-down zip | Brought. Older ones: found | Its folder |
| uv | [Its GitHub releases](https://github.com/astral-sh/uv/releases): SHA-256 | Brought | Its program |
| Poetry, tox | | Found at first | Its folder |
| .NET 6 and later: SDK, runtimes | [The releases index](https://builds.dotnet.microsoft.com/dotnet/release-metadata/10.0/releases.json): SHA-512 | Brought | Its folder |
| .NET Framework, MSBuild, Windows SDK, MSVC | Visual Studio's installer | Found, Windows | Those folders |
| Rust | rustup, from `static.rust-lang.org`. It reads the repository's file, and checks hashes itself | Found, as today. Its own toolchains are a later phase | As today |
| Go 1.21 and later | [go.dev/dl](https://go.dev/dl/?mode=json): SHA-256 | Brought, later phase | Its folder |
| Java (Eclipse Temurin), Maven, Gradle | [Adoptium's API](https://api.adoptium.net/): SHA-256 and signature. Maven: SHA-512. Gradle: SHA-256 | Brought, later phase | Its folder |
| Xcode, GPU drivers, system packages | | Found | None added |

## Data model

**A toolset**, as the evidence carries it:

```json
{
  "id": "sha256:5f0c…",
  "release": "0.57.0",
  "folders": [
    {
      "folder": "web",
      "tools": [
        { "tool": "node", "version": "20.20.2", "asked": "20", "from": "web/.nvmrc", "source": "brought", "sha256": "9c1a…" },
        { "tool": "pnpm", "version": "10.15.0", "asked": "10.15.0", "from": "web/package.json", "source": "brought", "sha512": "77d0…" }
      ]
    },
    {
      "folder": "runtime",
      "tools": [
        { "tool": "python", "version": "3.11.18", "asked": ">=3.11,<3.12", "from": "runtime/pyproject.toml", "source": "brought", "sha256": "ef9f…" }
      ]
    }
  ]
}
```

The id covers folders, tools and versions, not `source`: two workers with the same versions have the same id. `sets/<id>.json` on a machine adds where each program is; that never leaves the machine.

**What a worker reports**, a line per need:

```json
{ "folder": "plugins", "tool": "dotnet-framework-targeting-pack", "version": "4.6.2",
  "from": "plugins/Acme.Plugins.csproj", "state": "cant",
  "why": "not installed", "help": "add Microsoft.Net.Component.4.6.2.TargetingPack in the Visual Studio Installer" }
```

`state` is `here`, `bringing`, `can_bring` or `cant`. Paths of the machine are never in it. A peer that withholds its machine's readings sends only `state` and `help`.

**An entry of the catalogue:**

```json
{ "tool": "node", "version": "20.20.2", "line": "20", "supported_until": "2026-04-30",
  "archives": [ { "system": "windows-x64", "url": "https://nodejs.org/dist/v20.20.2/node-v20.20.2-win-x64.zip", "sha256": "…", "root": "node-v20.20.2-win-x64" } ] }
```

## Risks

| Risk | What we do |
|---|---|
| A launcher slows builds that start thousands of processes | A small program of its own, measured in its child. The real program's folder follows on `PATH` for its children if the target is missed |
| A tool finds itself by its own path and goes past the launcher | Right for child processes: they keep the same version. Tests per tool |
| The catalogue is too old for a repository | A clear sentence, frequent releases, and the machine's own copy still counts |
| The catalogue's script is attacked | Signatures checked there, 3 days' wait, a reviewed pull request, and today's rule that tests never download |
| A version out of support (.NET 8 and Node.js 20 are, since 2026) | It is brought when asked for, and named as out of support |
| A package's install script wants the network | It fails in the sandbox with a sentence that names the package |
| A check writes into the store | Read-only files, hashes checked, brought again |
| The Windows sandbox can't read the store for Claude's low-rights user | Proven first, before the model shells' child is done. Until then Claude keeps today's tools there, and its card says so |
| `dotnet msbuild -getItem` doesn't work offline for some projects | `packages.lock.json` is the sure way; the sentence proposes it |
| Disk | The limit, the 30 days, the disk floor |

## Phases

Each part is useful by itself, and they are built in this order.

**1. Node.js, seen and right**
- [#5035](https://github.com/mcbelton/proofkin/issues/5035): say which versions each folder asks for (the resolver)
- [#5036](https://github.com/mcbelton/proofkin/issues/5036): the catalogue and the store; bring Node.js by version
- [#5037](https://github.com/mcbelton/proofkin/issues/5037): launchers; checks run with their folder's Node.js
- [#5038](https://github.com/mcbelton/proofkin/issues/5038): the model's shell too, with Copilot, Claude and Codex

**2. Python and .NET**
- [#4894](https://github.com/mcbelton/proofkin/issues/4894): one Python for the model's shell (being built)
- [#5023](https://github.com/mcbelton/proofkin/issues/5023): a virtual environment per worktree
- [#5039](https://github.com/mcbelton/proofkin/issues/5039): Python by version
- [#5040](https://github.com/mcbelton/proofkin/issues/5040): .NET SDKs and runtimes by version

**3. Said, placed, signed**
- [#5041](https://github.com/mcbelton/proofkin/issues/5041): a worker says what it has and can bring; the evidence signs what ran

**4. Packages**
- [#5042](https://github.com/mcbelton/proofkin/issues/5042): Node packages in two parts, kept by lockfile and version
- [#5043](https://github.com/mcbelton/proofkin/issues/5043): Python packages in the same two parts
- [#5044](https://github.com/mcbelton/proofkin/issues/5044): private feeds
- [#5045](https://github.com/mcbelton/proofkin/issues/5045): NuGet packages

**5. Other systems**
- [#5046](https://github.com/mcbelton/proofkin/issues/5046): what can't be brought, `.proofkin/tools.toml`, and `os=` that places
- [#5047](https://github.com/mcbelton/proofkin/issues/5047): a Linux worker in WSL by one command

**6. The owner's view**
- [#5048](https://github.com/mcbelton/proofkin/issues/5048): the repository's Versions, warm-up, and the store's limit

**Later,** filed when phase 4 has landed: Go, Java with Maven and Gradle, Rust toolchains by rustup without the owner's hand, Poetry, building Python packages from source.

```mermaid
flowchart LR
    C1["Resolver"] --> C2["Store, Node.js"] --> C3["Launchers, checks"] --> C4["Model's shell"]
    P1["Issue 4894"] --> C5["Python"]
    C4 --> C5
    C4 --> C6[".NET"]
    C3 --> C7["Report, placement, evidence"]
    C4 --> C8["Node packages"]
    P2["Issue 5023"] --> C9["Python packages"]
    C5 --> C9
    C8 --> C9
    C8 --> C10["Private feeds"]
    C6 --> C11["NuGet"]
    C10 --> C11
    C7 --> C12["Found tools, os"]
    C12 --> C13["WSL worker"]
    C7 --> C14["Owner's view"]
    C8 --> C14
```

## Done when

- On one Windows machine with a WSL worker, a plan with a step each in `plugins/`, `platform/`, `web/`, `runtime/` and `acme/site` (test repositories of that shape) runs at the same time. Each step uses its folder's versions, and nobody installed Node.js, Python or the .NET SDK by hand.
- `plugins/` goes to the Windows worker that has the targeting pack, and `runtime/` to Linux. With no such worker, each step waits with a sentence that says what is missing and what helps.
- One step that changes `web/` and `runtime/` gets Node 20 in one and Python 3.11 in the other, in its model's shell and in its checks.
- The signed evidence of each step names its versions, and a boss on an older release still verifies it.
- A pull request that changes a version file can't make a worker ask any host that isn't in the release or approved by the owner. A test proves it with a server that must see no request.
- A private feed's token is found in no file, log, command line, evidence or model shell. A test searches for it.
- A second step in the same repository downloads and installs nothing.
- A repository without version files, and a machine with `bring_tools` off, work as before.
- `proofkin doctor`, the repository's page, **Peers › Details** and the step's card say the same versions.
- Docs: a page *Versions per project*; the security model, trust, install, housekeeping, plans, WSL and troubleshooting pages say what changed.
