# Work drive: a profile's work folders where builds run fast

A worker's checks build and test in the profile's **work folders**: its worktrees, its clones
of linked repositories, and the toolchains' caches (`CARGO_HOME`, `RUSTUP_HOME`, npm's cache
and the like). Where they are can cost the checks much of their time, and `proofkin doctor
--profile <profile>` says so for the OS it runs on ([what it says](doctor-work-folders.md),
issue #2268). Its fix is one command, run with the profile's agent stopped:

```powershell
proofkin setup work-drive --profile worker --dry-run    # shows the steps, changes nothing
proofkin setup work-drive --profile worker
```

| OS | What it does |
| --- | --- |
| Windows | Makes a Dev Drive, which Defender scans in performance mode, and moves the work folders onto it: the worktrees and clones by the profile's [work folder](work-folder.md), the caches by their variables |
| WSL | Moves the worktrees and clones from `/mnt/` (Windows' file system, which WSL reaches over 9P) to the distribution's own file system, by the profile's work folder |
| macOS | Keeps Spotlight and Time Machine out of the work folders |
| Linux | Changes nothing, and says why |

- [Consent and a dry run](#consent-and-a-dry-run)
- [Windows](#windows)
- [The mount task](#the-mount-task)
- [When the drive isn't there](#when-the-drive-isnt-there)
- [WSL](#wsl)
- [macOS](#macos)
- [Linux](#linux)
- [How it copies](#how-it-copies)
- [When it refuses](#when-it-refuses)
- [Antivirus](#antivirus)
- [After the move](#after-the-move)
- [From a worker's join script](#from-a-workers-join-script)

## Consent and a dry run

It shows each step, with the commands it runs, before it does anything, then asks `Go ahead
with these steps? [y/N]`. Only `y` or `yes` goes ahead. Anything else changes nothing, and so
does running it without a terminal to ask on: it stops, saying to run it in a terminal, or
with `--dry-run`.

`--dry-run` shows the steps, asks nothing and changes nothing. If the setup couldn't run now, it
still shows them, and ends with why (*Not now: profile 'worker''s agent is running…*).

A dry run on Windows, shortened (the Dev Drive's file and size are the defaults, and its letter
is the highest one free):

```text
Work drive of profile worker on Windows:
Steps:
  1. Make a Dev Drive: C:\ProgramData\Proofkin\work-drive.vhdx, a VHDX that grows as it fills, to at most 100 GB, formatted as a Dev Drive (ReFS) that Windows trusts, as W:; and a scheduled task, Proofkin\Mount work drive, that does nothing but mount it when Windows starts and when someone signs in, tried once with the drive detached. Both need elevation: Windows asks once.
       make the folder C:\ProgramData\Proofkin, which only SYSTEM and administrators may use
       diskpart /s, with a script it writes in C:\ProgramData\Proofkin, reading:
         …
       check that W: is the partition diskpart made of C:\ProgramData\Proofkin\work-drive.vhdx, with no file system yet
       format W: /DevDrv /Q /V:Proofkin, reading:
         Y
       fsutil devdrv trust W:
       make the scheduled task Proofkin\Mount work drive, which SYSTEM runs in Windows PowerShell when Windows starts and when someone signs in, also on battery, reading:
         …
       run the task Proofkin\Mount work drive once as SYSTEM, with the drive detached first unless something uses it, and check that W: is a partition of C:\ProgramData\Proofkin\work-drive.vhdx
  2. Copy the worktrees (…) and the clones (…) beside their new places in W:\proofkin, gently: …
  3. Point profile worker's work folder at W:\proofkin, as proofkin profile set work-dir does: …
  4. Copy CARGO_HOME (…) to W:\proofkin\caches\cargo and RUSTUP_HOME (…) to W:\proofkin\caches\rustup gently, as above, and compare each copy with its original.
  5. Point CARGO_HOME and RUSTUP_HOME at the copies for your account, and PATH at … in place of …, through the registry, keeping every other entry as it is:
       set PATH in HKCU\Environment (REG_EXPAND_SZ) to: …
       setx CARGO_HOME W:\proofkin\caches\cargo
       setx RUSTUP_HOME W:\proofkin\caches\rustup
  6. Remove the originals of CARGO_HOME (…) and RUSTUP_HOME (…), following no link: a link goes, never what it leads to.
Notes:
  - Antivirus exclusions stay as they are: what antivirus scans is each organization's security decision, and Proofkin never changes it. On a Dev Drive, Defender scans in performance mode, after each write.
  - the pnpm store (…) stays where it is: no variable moves it; move it to the Dev Drive by its own setting.
  - The setup makes the work folder W:\proofkin so that only your account, SYSTEM and administrators may use it, as your account's own folders are: no other account on this machine can change what runs from it.
  - Close the terminals and editors that run these toolchains until the setup is done: they use the old folders.
Nothing changed: --dry-run only shows the steps.
```

Without `--dry-run`, a setup that makes a Dev Drive asks two questions before it shows its steps:
where the Dev Drive's file goes (by default `%ProgramData%\Proofkin\work-drive.vhdx`) and how
large it may grow (by default 100, in GB, and at least 50). `--vhdx <file>` and `--size <GB>`
answer them. In WSL it asks which folder on the distribution's own file system should hold the
worktrees and clones (by default `~/proofkin-work`), which `--to <folder>` answers. With no
terminal to ask on, a question gets its default.

The setup exits with success when it did the steps, only showed them, had nothing to do, or you
said no. When it refused, or a step failed, it exits with an error that says why.

## Windows

The setup works only where `fsutil devdrv query` says Dev Drives are allowed (Windows 11 22H2
and later, unless the organization's policy turns them off); elsewhere it says why and changes
nothing. Work folders on a Dev Drive Windows trusts stay where they are.

1. **Make a Dev Drive.** It asks where its file goes and how large it may grow (see above).
   It makes the folder that holds the file so that only SYSTEM and administrators may use it,
   since SYSTEM mounts the file at start-up: a folder there already must be theirs, and not a
   link (a junction or symbolic link), and gets the same permissions; one another account made
   stops the step. It makes a dynamic VHDX, which grows as it fills, attaches it (`diskpart`,
   with a script file, so it stops at the first command that fails), checks with Windows'
   storage cmdlets that the drive letter is a partition of that VHDX with no file system yet,
   formats it as a Dev Drive (`format /DevDrv`), trusts it (`fsutil devdrv trust`), and gives
   it the highest free drive letter. A scheduled task, `Proofkin\Mount work drive`, run by
   SYSTEM, does nothing but mount it again and give it its letter back, at start-up and at
   sign-in, also on battery ([the mount task](#the-mount-task)). These steps need elevation:
   Windows asks once, for all of them, to run this program again as an administrator with only
   those steps.
2. **Copy the worktrees and clones** beside their new places on it, gently (see [How it
   copies](#how-it-copies)), and compare each copy with its original. It makes the work folder,
   `<drive>:\proofkin`, so that only your account, SYSTEM and administrators may use it, as
   your account's own folders are, whatever the drive's root lets every account do: no other
   account can change the worktrees, clones and caches there, nor what runs from them. A work
   folder there already must be your account's, SYSTEM's or the administrators', and not a
   link.
3. **Point the profile's work folder** at `<drive>:\proofkin`, as `proofkin profile set
   work-dir` does: the worktrees go to `<drive>:\proofkin\worktrees\<profile>`, the clones to
   `<drive>:\proofkin\repos\<profile>`, their shared folders and linked repositories follow, and
   so do those of the other profiles that point into them (its digital workers'), git's links
   to the worktrees are repaired, and the originals are removed.
4. **Copy the caches** to `<drive>:\proofkin\caches`: `CARGO_HOME`, `RUSTUP_HOME`, and the
   caches of npm, Yarn, pip, uv, Go, NuGet and Gradle where they exist, and compare them.
5. **Point their variables at the copies** for your account (`setx`), and `PATH` at the new
   `CARGO_HOME\bin` in place of the old one: your account's own `PATH` (`HKCU\Environment`), read
   and written through the registry as Unicode, of the type it has, every other entry as it is
   (none of a tool's text, which a console's code page would change), then running programs are
   told, as `setx` does. No junction is left behind. The pnpm store and the Maven repository
   have no variable that moves them: the setup names them, and they stay.
6. **Remove the caches' originals.** One an earlier setup couldn't remove (a file in it was
   open) goes in a later setup only while its copy has all it holds, compared again: what a
   program that used the old folder wrote in it since keeps it there, and the setup says so.

Then open a new terminal, or sign out and in, so programs see the new variables, and check
the result with `proofkin doctor --profile <profile>`. Close the terminals and editors that
run these toolchains until the setup is done: they use the old folders.

The mount task is why the work folders are there when Windows starts again: an agent whose
work folder isn't there refuses to start ([when the agent
starts](work-folder.md#when-the-agent-starts)). If you decline the elevation, or one of its
steps fails, the setup stops there and says what failed. If the steps made the VHDX before they
stopped, detach it in Disk Management and delete it before you run the setup again, since the
setup refuses a file that is there already. Keep it when only the try of the task failed: the
setup recorded the drive, and its next run makes the task again, tries it and goes on.

### The machine's drive

The Proofkin home keeps a record of the drive (`work-drive.json`), so the setup of another
profile on the machine uses the same Dev Drive, with no second elevation, and leaves what is on
it where it is: unelevated, fsutil can't open a volume on most machines, so it can't tell that
drive is a Dev Drive. To use a Dev Drive the machine has already, name a folder on it: `--to
E:\proofkin`. It must be on a Dev Drive Windows trusts, with room for what moves, and no drive
is made then. fsutil tells only from an elevated prompt on most machines: run the setup from
one to use `--to`.

The Dev Drive holds the worktrees, so the agent's disk floor, and the free disk space its
machine line shows, count its free space too: the worktrees' volume, beside the Proofkin
home's ([limits per agent](accounts-and-profiles.md#limits-per-agent)).

## The mount task

`Proofkin\Mount work drive` runs as SYSTEM and does one thing: the drive is there when an agent
needs it. A task made with `schtasks /SC ONSTART` isn't enough on a laptop, where it doesn't run
on battery, and doesn't run after *Shut down* with Fast Startup (the default on most laptops:
Windows resumes from a hibernation file, and a start-up trigger doesn't fire). So the setup
makes it from an XML definition, with:

- **Two triggers:** Windows starting, with a 30-second delay for the storage to be ready, and
  **anyone signing in**, which is what runs after Fast Startup.
- **Battery allowed:** it starts, and goes on, when the laptop is on battery.
- **A missed start runs** as soon as it can.
- **Up to 20 attempts, 15 seconds apart,** of `Mount-DiskImage -StorageType VHDX`. It first asks
  `Get-DiskImage` whether the image is attached, so one that is attached needs no mount. When
  the partition has another drive letter than the one recorded, or none, the task gives it the
  recorded letter back. When the drive is mounted already, with its letter, it changes nothing
  and ends well.

Each failed attempt goes, with its reason (Windows' own message), into `mount.log`, beside the
drive's file (by default `C:\ProgramData\Proofkin\mount.log`): *2026-01-02T03:04:05Z try 2 of 20:
…*, in UTC. After a failed try 20 the task ends with result 1, until the next start or sign-in.

**The setup tests the task once.** After it made the task, and with your one administrator
request, it detaches the drive and runs the task as SYSTEM, then checks that the drive is
there with its letter. A machine where SYSTEM can't mount (storage that isn't ready, a
privilege SYSTEM lacks, an image that comes up without its letter) is found then, not at the
next start: the setup says so, with the reason from `mount.log`, attaches the drive again and
stops. A drive file that is attached by another letter is detached by that letter. The setup never
detaches a drive in use, or while another profile's agent, a task or a check runs on the machine,
nor one it can't lock since it has no letter: when the drive stayed attached, or Windows doesn't
say whether it was, the setup says that SYSTEM's own mount of it is untried.

**Doctor** (`proofkin doctor --profile <profile>`) checks the task: that its triggers with their
delay, its account, its time limit (10 minutes) and its battery settings are the setup's, that it
runs Windows' own PowerShell with exactly the setup's script and nothing else, and the last
failure in `mount.log` with its time. It says when the task was changed or, on an English Windows,
isn't there. The setup records which volume the drive is, so another Dev Drive that got its letter
isn't taken for it.
While the record doesn't say (an earlier release's, or when Windows didn't tell), doctor says it
couldn't verify the drive, and the setup checks the letter against the drive's file, elevated,
before it moves anything there.
A setup of an earlier release made the task with `/SC ONSTART` alone. Doctor names it: *the
start-up task is an earlier release's: it tries once, only when Windows starts, never on
battery, and logs nothing*. To repair any of these, stop the profile's agent and run:

```powershell
proofkin setup work-drive --profile P
```

The setup finds the drive by its record and replaces the task with the one above. It doesn't
make a second drive, asks for an administrator once, and runs the test above. With the drive
mounted, it also goes on with any folders that still have to move. With the drive not mounted,
it only repairs the task and mounts the drive: run it again to check the folders.

### Check by hand on a laptop

After the setup, on a laptop that uses Fast Startup:

1. Check that Fast Startup is on (Control Panel › Power Options › Choose what the power buttons
   do), and that the battery is charged. Stop the agent.
2. **Shut down** the laptop (not *Restart*), disconnect the power, and start it on battery.
3. Sign in, still on battery. Within about a minute, the drive's letter is there in File
   Explorer. An agent that starts at sign-in waits for it, up to two minutes; otherwise start the
   agent now.
4. Check the task: `schtasks /Query /TN "Proofkin\Mount work drive" /V /FO LIST`. Its *Last
   Result* should be 0.
5. Run `proofkin doctor --profile P`: it should show the drive and the task as fine, and no last
   failure, or one older than this start, in `mount.log`. On the boss, Peers shows the worker
   without a missing-drive line, and a step sent to it runs.
6. Read the log: `Get-Content C:\ProgramData\Proofkin\mount.log`. There is none when no attempt
   ever failed. Only failures are in it: a few from this start, with the drive there now, are
   the retries doing their job.
7. To see the missing-drive case, stop the agent, detach the drive (Disk Management › right-click
   the drive's disk › Detach VHD), and start the agent, still on battery. Once it has started
   (after its two minutes' wait, when the sign-in service starts it), [what the worker
   does](#when-the-drive-isnt-there) shows: Peers and `proofkin doctor --profile P` give the
   missing-drive line and no advice to install the tools on the drive, and a step sent to the
   worker is refused with that reason.
8. Mount the drive again, still on battery (attach the file in Disk Management, or run the task as
   below), and leave the agent running. Doctor shows the drive at once. The agent looks within a
   minute, then measures its tools: Peers drops the line and shows their versions, and the refused
   step, sent again or resumed, runs.

If the letter isn't there, `mount.log` says why. To try again without a restart, run `schtasks
/Run /TN "Proofkin\Mount work drive"` in an administrator's terminal, or run `proofkin setup
work-drive --profile P`.

## When the drive isn't there

The mount task makes the drive appear, but it can be late or fail, and the worker must not
mistake that for a broken machine. An agent knows its drive is missing when its work folder, or
a toolchain cache a variable moved (`CARGO_HOME`, `RUSTUP_HOME`, npm's cache and the like), is on
a drive letter Windows has no drive for (or, with the setup's record of the drive, has another
volume for). Then:

- **At sign-in it waits.** An agent that starts when someone signs in waits for its drive, up to
  two minutes, before it goes on. With the drive there in time, it notices nothing.
- **It says one thing.** When the drive is still missing, the agent says so, and nothing else:

  > The work drive Z: isn't mounted: restart Windows, or run `proofkin setup work-drive
  > --profile belton`

  The letter is the missing drive's and the profile is the agent's own. When the work folder and
  the caches are on more than one missing drive, it adds the others: *Not mounted either: Y:*.
- **It takes no work.** The agent refuses new steps, with that line as the reason, until the
  drive is there. It doesn't run them with no work folder, so no check fails for a tool it can't
  find. It refuses pull request reviews too. Send or resume the refused work once the drive is
  back. When the drive goes while a pull request step runs, the step's next round waits for it.
- **It looks again every minute.** When the drive is there, the agent measures its tools anew,
  and goes on, with no restart of the agent or of Windows. If its work folder can't be used
  then, it says so instead, and doctor says why.
- **Claude and Codex need their Node.js.** When that is on the missing drive, their agent can't
  connect until the drive is back: meanwhile Peers shows it offline, and its own output and doctor
  give the line.
- **Peers and doctor show the one line** in place of the tools that are missing because of the
  drive. Peers doesn't say *Rust doesn't answer there: its clippy, fmt and test checks will
  fail*, and neither it nor `proofkin doctor --profile <profile>` says *MISS Rust: install Rust
  with rustup*. Doctor shows it as `MISS work drive`. Doctor's other lines, and any tool that
  is broken and isn't on the drive, stay as they were.

**Reinstalling Rust or Node.js isn't the remedy.** They are installed: rustup's toolchains and
Cargo live in the drive's `RUSTUP_HOME` and `CARGO_HOME`, and the `PATH` folders of Node.js or
another tool may be on it too. While the drive isn't there, they can't be found, and a new rustup
elsewhere finds no toolchain; `winget install Rustlang.Rustup` says that it is installed
already, and a second copy installed elsewhere is not what the caches and the setup expect.
What is missing is the drive: mount it by restarting Windows, or with `proofkin setup
work-drive --profile P`, which repairs the [mount task](#the-mount-task) too. A tool installed
somewhere else, such as in Program Files, is not explained by the drive, and keeps its own line
and advice.

## WSL

The worktrees and clones move from under `/mnt/` to `~/proofkin-work` (it asks, with that as
its answer by default), or to the folder `--to` names, by the profile's work folder, as on
Windows' steps 2 and 3. The folder must be an absolute path on the distribution's own file
system, not under `/mnt/`: if your home folder is under `/mnt/` too, name one with `--to`. A
cache under `/mnt/` stays: the setup names it and the variable that moves it, which your
shell's profile sets. With the worktrees and clones on the distribution's own file system
already, there is nothing to move.

## macOS

For each work folder Spotlight indexes, it writes a `.metadata_never_index` file in it, the
mark `proofkin doctor` checks; if Spotlight still indexes one, add it in **System Settings ›
Spotlight › Search Privacy**. For those Time Machine backs up, it runs `tmutil addexclusion`,
which keeps each out wherever it moves and needs no administrator. It makes a folder that isn't
there yet first, so there is something to exclude. Nothing moves. If both leave out every work
folder already, there is nothing to do.

## Linux

It changes nothing, with `--dry-run` or without, and says why: what the setup fixes elsewhere
(Defender's scans off a Dev Drive on Windows, WSL's `/mnt/`, Spotlight and Time Machine on
macOS) doesn't slow builds on Linux. What can is an endpoint agent's scans, which Proofkin
never changes: `proofkin doctor --profile <profile>` shows its share of the processors during
the profile's last checks ([Linux](doctor-work-folders.md#linux)).

## How it copies

A fast copy starved the boss's web UI on 2026-12-12, so the setup copies gently:

- on one thread, at low priority (Windows' background mode, which lowers the thread's
  processor, disk and memory priority; in WSL, the lowest nice value and idle disk priority);
- pausing while the processors are 80% busy or more: it looks at them before each file and
  after every 16 MiB it reads or writes, and, once paused, every 5 seconds, going on when they
  are under 80%. It says so as it goes (*paused: the processors are 91% busy; the copy goes on
  once they are under 80%*, then *going on*).

Files keep their contents, modification times (git and builds go by them) and read-only
marks. Links are copied as links, never followed, and a link into a folder that moves points
at the same place in the copy (on Windows, a folder's link to a place on the machine is
copied as a junction, which needs no privilege; any other link is a symbolic link, which
Windows lets you make with Developer Mode on, or elevated: without either the copy fails,
saying so, and the original stays as it was).

Each copy is then compared with its original, file by file and byte by byte. What differs is
copied again; a copy that still differs fails the setup, and the original stays as it was.
The originals are removed last, once the work folder or the variables point at the copies,
following no link: a link goes, never what it leads to.

So a setup that stops, or fails, loses nothing. Until the work folder points at them, the copies
of the worktrees and clones wait beside their places as `.<name>.proofkin-copy`. Run the setup
again: it makes no second Dev Drive, keeps the files it copied whole (the same size and
modification time), copies again a file it was writing, removes from the copy what the original
has no more, and goes on.

## When it refuses

It refuses, asking and changing nothing:

- while the profile's agent runs: stop it, run the setup, then start it again (a digital
  worker stops with its owner's agent). The setup holds the agent's lock while it works, so
  no agent starts with the profile meanwhile;
- while a `proofkin join` of the profile didn't finish: run that command again first;
- while a task or check works in one of the profile's worktrees;
- when it moves the caches every agent on the machine uses: while another profile's agent
  runs on the machine, or a task or check runs there.

A dry run shows its steps all the same, and ends with the reason (*Not now: …*). A real run
also refuses, before it shows its steps, a work folder that `proofkin profile set work-dir`
refuses ([setting it](work-folder.md#setting-it), [when a change is
refused](work-folder.md#when-a-change-is-refused)): among them, while the agent of another
profile whose shared folders point into the profile's clones, such as its digital worker's,
runs. It holds those profiles too until it is done, so none of their agents starts meanwhile.

Before it shows its steps, a real run or a dry run also refuses, saying why:

- a profile that doesn't exist;
- on Windows: a Dev Drive file that isn't the absolute path of a `.vhdx` file, has a control
  character (such as a line break), `"`, `<`, `>`, `|`, `?`, `*` or `%` in its path, or is
  there already; a size under 50 GB, or too small for what moves (those folders' size, a tenth
  more and 1 GiB); a volume that holds the file with less room than that; no free drive letter
  (D: to Z:); a `--to` folder that isn't an absolute path on a Dev Drive Windows trusts, or one
  fsutil can't tell is (unelevated, on most machines), or has too little room for what moves
  (`--to` can't be combined with `--vhdx` or `--size`); an account's own `PATH` the registry
  can't give as text, when it moves `CARGO_HOME`: the PATH it wrote would lose the entries of
  the one there;
- in WSL: a folder that isn't an absolute path, is under `/mnt/`, or has too little room for
  what moves.

## Antivirus

The setup never changes antivirus exclusions, on any OS: what antivirus scans is each
organization's security decision, and the setup says so. On a Dev Drive, Defender still
scans, in performance mode: after each write rather than during it. The elevated process the
setup starts runs only the steps that make its Dev Drive and the start-up task, exactly as the
setup builds them (`diskpart`, its checks of the drive and its try of the task with Windows' own
PowerShell, `format`, `fsutil devdrv trust` and `schtasks`, from the folder Windows says is its
system folder, not one the environment names), and refuses anything else before it runs a thing.

## After the move

As each of a profile's checks runs, its agent measures what antivirus keeps busy of the
processors meanwhile, what the check keeps busy itself, and how many checks run at once
([how antivirus is measured](doctor-work-folders.md#how-antivirus-is-measured)). Once the work
folder or the variables point at the copies, the setup keeps the profile's last checks as those
before the move (*kept the profile's last 8 checks as those before the move: once 3 more ran in
the new place, its boss's capacity check measures what the move freed of the processors, and
suggests a higher machine task budget if that makes room for more tasks*). With none measured
yet, it keeps nothing and says nothing. On macOS nothing moves and nothing is measured, so the
capacity check has no move to look at.

Once 3 of the profile's checks ran in the new place, the machine's report says what antivirus
kept busy for each check running, before the move and since, for a day, and its boss's capacity
check looks at it once, while the machine stays within its limits
([capacity](accounts-and-profiles.md#capacity)):

- When the processors the move freed at the machine's task budget (what antivirus keeps busy
  for each check running, less than before, times that budget) make room for more tasks, each
  as busy as a check keeps it itself and antivirus with it (or, where the checks' own use isn't
  measured, its share of the machine's processors at that budget), and at least one
  processor, it suggests a budget higher by as many, at most double, with the evidence: *the
  machine of w1 and w2: since its work folders moved, antivirus keeps 5.2 fewer processors
  busy at its task budget of 4; suggest a machine task budget of 6*, for each of the machine's
  agents whose own budget is lower. The boss shows it in its feed and on the machine's card,
  and, as with the capacity check's other proposals, applies it only with automatic limits on
  and within the owner's ranges; otherwise it sends it to the peer for its owner to apply.
- It suggests nothing when the move freed less than a task's processors, for a machine without
  a task budget (its agents' slots limit it, and the hourly review proposes a slot more when
  tasks keep waiting), or when the budget changed since to less, or to what it would suggest
  or more.

## From a worker's join script

The script that joins a worker, such as the kit's `join-worker.ps1`, is the place to offer the
setup: once `proofkin join` has finished and before it starts the agent. The kit's scripts
aren't part of this repository, so this page describes the command a join script runs and what
that command needs, not a script's own questions:

```powershell
proofkin setup work-drive --profile worker
```

- **The agent stopped.** The setup refuses while the profile's agent runs, and while a `proofkin
  join` of the profile didn't finish. `proofkin join --start` runs the agent in the terminal,
  so a script that offers the setup leaves `--start` out, and starts the agent itself
  afterwards (join prints the command: `Start the worker: proofkin --name=<name> …`).
- **The profile.** The one `proofkin join` set up: `--profile` names it, and the setup stops
  when there is none.
- **A terminal, and someone there.** It asks for its owner's consent in the terminal, and
  where it has none it changes nothing and says so. On Windows, Windows asks for elevation
  once, when it makes the Dev Drive.
- **Its own consent.** Whatever the script asked before, the command shows its steps and asks
  `Go ahead with these steps? [y/N]` before it changes anything.
- **Its exit status.** Success when it did the steps, only showed them, had nothing to do, or
  its owner said no. An error, with the reason, when it refused or a step failed.

A script can offer it like this, with the profile `proofkin join` set up:

```powershell
$workerProfile = "worker"
$answer = Read-Host "Move profile $workerProfile's work folders where its builds run fast? (y/N)"
if ($answer -match '^(y|yes)$') {
    proofkin setup work-drive --profile $workerProfile
}
```

Where it has nothing to do, on Linux or with the work folders in the right place already, it
says so and changes nothing.
