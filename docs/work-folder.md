# Work folder: where a profile's worktrees and clones live

A worker's checks build and test in the profile's worktrees and its clones of linked
repositories. By default they are next to the profiles folder, in the home folder:
`~/.proofkin-worktrees/<profile>` and `~/.proofkin-repos/<profile>` (under `PROOFKIN_HOME`
when it names another folder). On Windows that is the system drive, where Defender scans every
file a build writes as it is written. A **work folder** puts them somewhere else, on a Dev
Drive say, with no junction (issue #2268):

| What | Where |
| --- | --- |
| Worktrees, with their build caches | `<work folder>/worktrees/<profile>` |
| Clones of linked repositories | `<work folder>/repos/<profile>` |

The work folder holds these two. The toolchains' caches (`CARGO_HOME`, `RUSTUP_HOME`, npm's
cache and the like) aren't in it: each goes by its own variable, which `proofkin setup
work-drive` can point at a Dev Drive on Windows ([work drive](work-drive.md)). `proofkin
doctor` checks the worktrees, the clones and those caches together, as the profile's **work
folders** ([what it says](doctor-work-folders.md)).

- [Setting it](#setting-it)
- [Which one wins](#which-one-wins)
- [What a change does](#what-a-change-does)
- [When a change is refused](#when-a-change-is-refused)
- [When the agent starts](#when-the-agent-starts)

## Setting it

```powershell
proofkin profile set work-dir D:\proofkin --profile worker
proofkin profile set work-dir "" --profile worker    # back to PROOFKIN_WORK_DIR, or the default
```

Or, for every profile of the Proofkin home that sets none of its own, set the variable where
the agent starts:

```powershell
[Environment]::SetEnvironmentVariable("PROOFKIN_WORK_DIR", "D:\proofkin", "User")
```

The folder must be an absolute path, with no `..` in it, that Proofkin can make and write in.
The worktrees and clones in it can't be in or around where the profile keeps them now, in one
of its shared folders (its peers would find them there), or in a folder tasks may not use,
such as the profiles folder or the credentials in the home folder. Proofkin refuses a folder
that doesn't fit, says why, and changes nothing.

Without either, nothing moves: the worktrees and clones stay where they always were.

`proofkin setup work-drive --profile worker` sets it for you where the builds run fast: on
Windows it makes a Dev Drive and points the work folder at `<drive>:\proofkin`, and in WSL at
a folder on the distribution's own file system, copying gently first ([work
drive](work-drive.md)).

## Which one wins

The profile's own setting wins over `PROOFKIN_WORK_DIR`. The setting is saved in the
profile, so the agent, `proofkin doctor`, `proofkin worktrees` and the checks all read the same
folder; a variable can differ between the environment the agent starts in and a terminal's.
`PROOFKIN_WORK_DIR` applies only to the profiles of the Proofkin home the program runs with,
not to a profile opened from another folder, such as a test's.

`proofkin doctor` says which one set each profile's work folder, and whether the agent can use
it, before it checks the worktrees and clones in it ([the work folder
line](doctor-work-folders.md#the-work-folder-line)).

## What a change does

`proofkin profile set work-dir` moves the profile's worktrees, with their build caches and
any a stopped agent left behind, and its clones to the new folder:

- on the same drive, it renames them; on another drive, it copies each whole beside its new
  place first, keeping files' modification times and read-only marks, and removes the original
  once the change is saved. That copy isn't paced: it doesn't pause while the processors are
  busy, as the setup's does ([how it copies](work-drive.md#how-it-copies));
- its shared folders and linked repositories point at their new paths, and so do those of the
  other profiles in its profiles folder that point into them, such as its digital workers'
  (a worker shares its owner's folders at their paths): the command names them, and git's
  links to their worktrees are repaired too;
- `git worktree repair` fixes the links git keeps between each clone and its worktrees, so git
  works in the moved worktrees and the next task takes the next number beside them;
- a folder of the same name already in the new place stays where it is, and the command says
  so;
- a move that fails puts back what it moved, and the setting stays as it was.

It ends by printing what moved. A rustup directory override set on the old folders doesn't
follow them: check the new ones with `proofkin doctor --profile <profile>`.

Links inside the moved folders keep the targets they had. One that leads into them by its
absolute path, such as the junctions pnpm and npm workspaces make in `node_modules` on
Windows, still leads to the old place, which is gone: install the packages again in that
worktree (a folder's checks mostly do). On another drive, the change makes each link again as a
symbolic link, which Windows allows only with Developer Mode on, or elevated: without either,
it fails and puts back what it moved. `proofkin setup work-drive` moves the folders with links
into them pointing at the copies ([how it copies](work-drive.md#how-it-copies)).

A change of `PROOFKIN_WORK_DIR` moves nothing: clones made before stay at the paths their
shared folders have, and new worktrees start in the new folder. `proofkin profile set
work-dir` moves what it finds in the profile's work folder now, next to the profiles folder,
and in `PROOFKIN_WORK_DIR`'s folder.

## When a change is refused

The change is refused, and nothing moves, while:

- the profile's agent runs: it keeps the work folder it started with. Stop it, change the work
  folder, then start it again (a digital worker stops with its owner's agent);
- a task or check works in one of its worktrees;
- the agent of another profile whose shared folders or linked repositories point into its
  worktrees or clones (its digital workers') runs, or a task or check works in one of that
  profile's worktrees: its tasks work in the folders that move, and what they wrote after a
  folder was copied would go with the original. The change holds those profiles until it is
  done, so none of their agents starts meanwhile;
- a `proofkin join` of the profile didn't finish: run that command again first.

## When the agent starts

An agent checks its profile's work folder as it starts: it makes the folder if it isn't there
yet, and writes a file in it. If it can't, it refuses to start, saying what set the folder and
how to fix it, so its tasks never start in a folder that is gone. When Windows has no such drive
now, the agent starts, but [takes no work until the drive is
there](work-drive.md#when-the-drive-isnt-there).
