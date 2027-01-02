# What `proofkin doctor` says about where a worker's builds run

A worker's checks build and test in its profile's **work folders**: its worktrees, its clones of
linked repositories and the toolchains' caches. Where they are can cost the checks much of their
time, for a different reason on each OS: Defender scans every file a build writes on Windows,
WSL reaches Windows' files slowly, Spotlight and Time Machine read them on macOS, and an
endpoint agent can scan them on Linux. `proofkin doctor` checks them for the OS it runs on,
says what each problem costs the checks and how to fix it, and changes nothing (issue #2268).

```powershell
proofkin doctor                      # every profile's work folders, among doctor's other checks
proofkin doctor --profile worker     # only the worker profile's, among that profile's checks
```

- [What it checks](#what-it-checks)
- [Reading its lines](#reading-its-lines)
- [The work folder line](#the-work-folder-line)
- [Windows](#windows)
- [WSL](#wsl)
- [macOS](#macos)
- [Linux](#linux)
- [Other systems](#other-systems)
- [How antivirus is measured](#how-antivirus-is-measured)
- [Fixing what it finds](#fixing-what-it-finds)

In the examples, `worker` is the profile. Use your own.

## What it checks

For each profile, it lists the profile's work folders and checks them:

| Work folder | Where |
| --- | --- |
| The worktrees, with their build caches | `~/.proofkin-worktrees/<profile>` |
| The clones of linked repositories | `~/.proofkin-repos/<profile>` |
| The toolchains' caches that exist | Where their variables or defaults put them: `CARGO_HOME` and `RUSTUP_HOME`, and the caches of npm, pnpm, Yarn, pip, uv, Go (modules and builds), NuGet, Maven and Gradle |

With `PROOFKIN_HOME` set, the worktrees and clones are under it. With a [work
folder](work-folder.md) set, they are in `<work folder>/worktrees/<profile>` and
`<work folder>/repos/<profile>`.

Where a junction or a symbolic link leads is where its folder is: a line shows both
(`C:\Users\me\.proofkin-worktrees\worker → D:\worktrees\worker`). A folder that isn't made yet
counts where it will be made, on the volume of the nearest folder above it that exists, and its
line says so (`not made yet`).

`proofkin doctor` checks every profile, in the lines after the profiles' own. With `--profile`,
it checks only that profile, in its other checks (after its tools, before GitHub's answers about
its linked repositories).

## Reading its lines

Each profile's lines start with `Work folders of profile worker (its worktrees, clones and
toolchain caches) on <OS>:`. Each line after it starts with a mark:

| Mark | Means |
| --- | --- |
| `OK` | It is as it should be. |
| `MISS` | A problem. The line says what it costs the checks and how to fix it, mostly with `proofkin setup work-drive --profile worker` ([work drive](work-drive.md)). |
| `NOTE` | What doctor couldn't tell, or what Proofkin can't change. |

These lines cost the checks time, not function, so they never make doctor say the machine isn't
ready. An example on Windows, shortened:

```text
  Work folders of profile worker (its worktrees, clones and toolchain caches) on Windows:
  MISS dev drive              C: isn't a Dev Drive, and holds the worktrees (C:\Users\me\.proofkin-worktrees\worker) and …: Defender scans every file their builds write there in line with the write, which slows the checks and takes processors from them (Defender used 51% of the processors during the profile's last 10 checks). … Fix: proofkin setup work-drive --profile worker
  MISS antivirus              Defender used 51% of the processors (8.1 of 16, on average) during the profile's last 10 checks, while the checks themselves used 0.8: MsMpEng 6.8, MsSense 0.9. … Fix: move the work folders to a Dev Drive, which Defender scans in performance mode: proofkin setup work-drive --profile worker
```

## The work folder line

When the profile has a [work folder](work-folder.md), its own or `PROOFKIN_WORK_DIR`'s, the first
line after the heading says which set it and whether the agent can use it:

| Line | Means | What to do |
| --- | --- | --- |
| `OK work folder`: `D:\proofkin (the profile's own setting): the worktrees in D:\proofkin\worktrees\worker, the clones in D:\proofkin\repos\worker` | The folder is there. The line also says when the profile's own setting wins over `PROOFKIN_WORK_DIR`. | Nothing. |
| `NOTE work folder`: `… isn't made yet: the agent makes it as it starts` | A folder above it is there, it isn't. | Nothing. |
| `MISS work folder`: `… isn't there, nor is its drive: the agent takes no work until it is (mount the drive), or change it: proofkin profile set work-dir <folder> --profile worker` | No folder above it is there either, so the agent can't make it. On Windows it starts without the drive and [refuses work until it is there](work-drive.md#when-the-drive-isnt-there); a network share that isn't there keeps it from starting. | Mount the drive, or set another work folder. |
| `MISS work folder`: `… isn't an absolute path: the agent won't start with it, and the worktrees and clones stay next to the profiles folder` | `PROOFKIN_WORK_DIR`, or a profile edited by hand, names a relative path. | Set an absolute path: `proofkin profile set work-dir <folder> --profile worker`. |

## Windows

Doctor first asks `fsutil devdrv query` whether this machine allows Dev Drives. If it does, it
groups the work folders by the volume that holds them and asks `fsutil devdrv query <volume>`
once for each. On a **Dev Drive** Windows trusts, Defender scans in performance mode: after each
write, instead of in line with it. A volume that isn't ReFS is never a Dev Drive, even when
fsutil can't open it without elevation.

| Line | When | What it costs | Fix |
| --- | --- | --- | --- |
| `OK dev drive` | The volume is a Dev Drive Windows trusts. | Nothing: Defender scans after the write. | None. |
| `MISS dev drive`: `C: isn't a Dev Drive, and holds …` | Dev Drives are allowed here, and the volume isn't one. | Defender scans every file the builds write there in line with the write, which slows the checks and takes processors from them. The line adds Defender's share of the processors during the profile's last checks, when they were measured and Defender ran. | `proofkin setup work-drive --profile worker` makes a Dev Drive and moves the folders there. |
| `MISS dev drive`: `D: is a Dev Drive that Windows doesn't trust` | The volume is a Dev Drive, but Windows doesn't trust it. | The same: Defender scans it as it does any other volume. | The setup, or `fsutil devdrv trust D:` from an elevated prompt. |
| `NOTE dev drive`: `couldn't tell whether E:, which holds …, is a Dev Drive` | fsutil couldn't open a ReFS volume, often with `Access is denied` when it isn't elevated. | Not known. | Run `proofkin doctor --profile worker` from an elevated prompt. |
| `NOTE dev drive`: `Dev Drives aren't allowed on this machine (…)` | The machine's policy turns them off. | The work folders can't move to one. | Only the machine's administrators can allow them. |
| `NOTE dev drive`: `this Windows has no Dev Drives` | fsutil doesn't know the command: Dev Drives came with Windows 11 22H2. | The work folders can't move to one. | None. |
| `NOTE dev drive`: `couldn't tell whether this machine allows Dev Drives` | fsutil answered something else, which the line quotes. | Not known. | None known: the line quotes what fsutil said. |

Work folders all on trusted Dev Drives, with Defender taking little of the processors, give only
`OK` lines.

Where the setup made the machine's Dev Drive, a `work drive` line says whether it is mounted and
whether [the task that mounts it](work-drive.md#the-mount-task) is this release's, with the
last failure in the task's log:

| Line | When | Fix |
| --- | --- | --- |
| `OK work drive` | The drive is mounted, and the task mounts it at start-up and sign-in. | None. |
| `MISS work drive` | The drive isn't mounted, doctor couldn't verify it since the setup's record doesn't say which volume it is, its task is an earlier release's, was changed or is gone, or the setup's last try of the task failed. | `proofkin setup work-drive --profile worker` repairs the task, mounts the drive and records its volume. |

When the drive of the work folder, or of a cache a variable puts there, isn't mounted, doctor
says so before its other checks, and isn't ready (the line above still gives the task's state and
last failure):

```text
  MISS work drive             The work drive W: isn't mounted: restart Windows, or run `proofkin setup work-drive --profile worker`
```

When more than one of these drives isn't mounted, the line ends with the others: *Not mounted
either: X:*. Doctor then leaves out the tools that aren't found and that one of these drives
explains, which need no install: Rust when `CARGO_HOME` or `RUSTUP_HOME` is on it, and Node.js,
Git or a tool of the folders' checks and hooks when `PATH` has a folder on it named for that tool,
such as `W:\node`, `W:\Git\cmd` or `W:\jdk-21\bin`. With Node.js, it leaves out what only its
absence causes of the built-in MCP servers, and keeps their other problems, such as a version that
isn't one. Doctor can't tell what a folder such as `W:\tools` held, so it
keeps the lines of the tools it doesn't find. A tool that is found elsewhere but is too old, fails
or can't be started keeps its line too, except a Rust that says no version while `RUSTUP_HOME` is
on the drive: its toolchains are there. The Rust checks of the profile's folders are left out only
when `rustc` isn't on `PATH`, or rustup says it has no toolchain: with a `rustc` that can't start,
doctor still makes them.

Defender's own line says what it takes of the processors ([how it is
measured](#how-antivirus-is-measured)):

| Line | When | Fix |
| --- | --- | --- |
| `OK antivirus` | No Defender process ran during the profile's last checks, or they used under 10% of the processors. | None. |
| `MISS antivirus` | Defender used 10% or more of the processors during the profile's last checks. It scans each file their builds write, which slows the checks and takes processors from them. | The setup, as above. If the work folders are on Dev Drives already: what else Defender scans is your organization's security decision, and Proofkin never changes antivirus settings. Where Dev Drives aren't allowed: ask the administrators to allow them, then run the setup. |
| `NOTE antivirus` | None of the profile's checks has been measured yet. | Run a check: doctor shows the share after it. |

## WSL

Doctor reads where the work folders are, links followed, and runs no tool.

| Line | When | What it costs | Fix |
| --- | --- | --- | --- |
| `OK wsl file system` | None is under `/mnt/`. | Nothing. | None. |
| `MISS wsl file system`: `the clones (…) and CARGO_HOME (/mnt/d/cargo) are under /mnt/, on Windows' file system, which WSL reaches over 9P` | A work folder is under `/mnt/`, where WSL mounts Windows' drives. | Builds there run many times slower than on the distribution's own file system. | `proofkin setup work-drive --profile worker` moves the worktrees and clones to the distribution's own file system. A cache under `/mnt/` stays: the setup names the variable that moves it, which your shell's profile sets. |

WSL also gets the endpoint agent's line, as [Linux](#linux) does. Windows' Defender isn't in it:
the processes it watches are the Linux ones.

## macOS

Doctor asks `mdutil -s <volume>` once for each volume and `tmutil destinationinfo`, then, when
Time Machine has a backup disk, `tmutil isexcluded` for each folder.

| Line | When | What it costs | Fix |
| --- | --- | --- | --- |
| `MISS spotlight`: `Spotlight indexes the worktrees (…) and …` | `mdutil` says indexing is enabled on the folder's volume, and no folder on its path is named `*.noindex` or holds a `.metadata_never_index` file. | Spotlight reads every file the builds write, which takes processors and disk from the checks. | `proofkin setup work-drive --profile worker` writes a `.metadata_never_index` file in each folder Spotlight indexes. If Spotlight still indexes one, add it in **System Settings › Spotlight › Search Privacy**. |
| `OK spotlight` | Indexing is off, or the folders are kept out. | Nothing. | None. |
| `MISS time machine`: `Time Machine backs up the worktrees (…) and …` | `tmutil destinationinfo` names a backup disk, and `tmutil isexcluded` says neither the folder nor one above it is excluded. | Every backup copies the build output and the caches, which fills the backup disk and takes disk and processors from the checks while it runs. | The setup runs `tmutil addexclusion` for each folder Time Machine backs up. |
| `OK time machine` | There is no backup disk, or the folders are excluded. | Nothing. | None. |
| `NOTE spotlight`, `NOTE time machine` | `mdutil` or `tmutil` didn't say, or macOS didn't say which volume holds a folder. | Not known. | None known: the line quotes what the tool said. |

macOS has no antivirus line: Proofkin doesn't read its antivirus.

## Linux

Doctor runs no tool. It gives the endpoint agent's share of the processors, if there is one: the
agent of Defender for Endpoint (`wdavdaemon`), CrowdStrike Falcon, SentinelOne, Sophos, Trend
Micro Deep Security, Carbon Black, Elastic or ClamAV ([how it is
measured](#how-antivirus-is-measured)).

| Line | When | What it costs | Fix |
| --- | --- | --- | --- |
| `OK antivirus` | No endpoint agent ran during the profile's last checks, or they used under 10% of the processors. | Nothing. | None. |
| `MISS antivirus`: `the endpoint agent (wdavdaemon) used 14% of the processors …` | It used 10% or more. | It scans each file the builds write, which slows the checks and takes processors from them. | What it scans is your organization's security decision, and Proofkin never changes antivirus settings. The line names the work folders to ask the machine's administrators to leave out. |
| `NOTE antivirus` | None of the profile's checks has been measured yet. | Not known. | Run a check: doctor shows the share after it. |

`proofkin setup work-drive` changes nothing on Linux, and says why: what it fixes elsewhere
doesn't slow builds here.

## Other systems

Doctor says `NOTE work folders` and that Proofkin has no checks of where work folders are on this
OS.

## How antivirus is measured

While one of the profile's checks runs, the `proofkin` program reads the antivirus's processes in
the process list as the check starts and as it ends: two looks, nothing in between. What they
used meanwhile, with what the check's own processes used and how many checks ran at once, is kept
for each profile whose worktrees, clones or shared folders hold the check's folder: its last 10
checks, in `check-slots/antivirus.json` in the Proofkin home the agents on the machine share. A
check outside every profile's folders keeps nothing, and a profile that is gone is forgotten.

- **Windows:** Defender's `MsMpEng` (its scanning engine), `MsSense` (Defender for Endpoint's
  sensor), `MpDlpService` (data loss prevention) and `SenseNdr` (network detection).
- **Linux and WSL:** the endpoint agents above, by their process names: `wdavdaemon`,
  `falcon-sensor`, `s1-agent`, `s1-scanner`, `sophos_threat_detector`, `ds_agent`, `cbagentd`,
  `elastic-endpoint`, `clamd` and `clamonacc`.
- **macOS:** none.

The line gives their share of the processors in percent, the processors they kept busy on
average (`8.1 of 16`) and, for each process, how many (`MsMpEng 6.8, MsSense 0.9`), beside what
the checks themselves used. It is `MISS` from 10%, `OK` below that or when no such process ran,
and `NOTE` while none of the profile's checks has been measured.

## Fixing what it finds

- `proofkin setup work-drive --profile worker` moves the work folders (Windows, WSL) or keeps
  Spotlight and Time Machine out of them (macOS). It shows its steps and asks first, and it
  never changes antivirus exclusions ([work drive](work-drive.md)).
- `proofkin profile set work-dir <folder> --profile worker` puts the worktrees and clones in a
  folder you choose ([work folder](work-folder.md)).
- What antivirus scans is each organization's security decision. Proofkin only measures it, and
  never changes it: ask the machine's administrators.

Run doctor again to see the lines turn `OK`. The antivirus line follows what the profile's next
checks measure. After a setup moved the folders, the boss's capacity check also looks at what the
move freed, and may suggest a higher task budget for the machine ([after the
move](work-drive.md#after-the-move)).
