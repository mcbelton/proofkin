# An agent in WSL shares its Windows host's machine

WSL's Linux runs on the same machine as Windows, but an agent there keeps a Proofkin home of
its own (`~/.proofkin` in the distribution), with a machine ID of its own. A boss used to count
it as a machine apart from the agents on Windows: each had the machine's whole task budget, so
together they could run twice what the machine takes. Now an agent in WSL is counted with its
Windows host's agents, for the machine's task budget and for the boss's capacity check (issue
#2268).

- [How it finds its host](#how-it-finds-its-host)
- [When it can't](#when-it-cant)
- [What the boss counts](#what-the-boss-counts)
- [Its own work folders](#its-own-work-folders)

## How it finds its host

As it starts, an agent in WSL asks Windows, through WSL's interop, where Windows' Proofkin home
is: `cmd.exe /d /c set` gives Windows' `PROOFKIN_HOME`, else its account's folder
(`USERPROFILE`, with `.proofkin` in it, or `.p2pagents` while that is all there is), and
`wslpath -u` turns that into a path under `/mnt/`. It reads the machine ID the Windows agents
keep there (`machine-id`), and registers its own endpoint ID in that home's `machine-guests`
folder. Its machine report then names the Windows machine as its host, and the Windows agents'
reports name it among their machine's guests.

It reads its host again each time it starts, and registers again every hour while it runs: the
Windows agents forget a registration that wasn't renewed for a day, as the agent that made it
stopped long ago. An agent whose `PROOFKIN_HOME` names a Proofkin home other than its account's
own (as each test's does) never registers, and says so, so a test's agents never take a real
one's place among the guests a host reports. Outside WSL, an agent has no host.

## When it can't

It reports its own machine, as before, and says why as it starts: *This agent runs in WSL, but
bosses count it as a machine of its own, apart from its Windows host's agents and their task
budget: …*

| It says | What it means, and what to do |
| --- | --- |
| `WSL's interop didn't start cmd.exe: interop, or Windows' PATH in WSL, is off in /etc/wsl.conf` | The agent runs Windows' `cmd.exe` to ask where Windows' Proofkin home is. Turn interop on (`[interop]` `enabled = true`, and `appendWindowsPath = true`), then start the agent again. |
| `cmd.exe /d /c set failed: …`, `Windows didn't say its account's folder (USERPROFILE)` | `cmd.exe` started and failed, or its answer named neither `PROOFKIN_HOME` nor `USERPROFILE`. Run `cmd.exe /d /c set` in WSL to see what Windows answers. |
| `this WSL has no wslpath`, `wslpath couldn't reach C:\Users\me: …` | The agent turns Windows' path into one under `/mnt/` with `wslpath -u`. |
| `no agent has run on its Windows yet: /mnt/c/Users/me/.proofkin/machine-id isn't there` | Start an agent on Windows once, then this one again. |
| `/mnt/c/Users/me/.proofkin/machine-id doesn't hold a machine ID`, `couldn't read …` | The file isn't a machine ID, or WSL can't read it. Windows' own agents refuse a file that isn't one too: remove it, and the next agent that starts on Windows makes a new one. |
| `couldn't register it in /mnt/c/Users/me/.proofkin/machine-guests: …` | Let your account write Windows' Proofkin home from WSL, then start the agent again. |
| `PROOFKIN_HOME names a Proofkin home other than the account's own, as a test's does, …` | The agent runs with another home than `~/.proofkin`. Leave `PROOFKIN_HOME` unset (or set it to that folder) where the agent starts, then start it again. |

## What the boss counts

A boss counts an agent in WSL with its host's agents only when both agree: the WSL agent's
report names the host, and the host's report names the WSL agent's endpoint ID, which only
something that writes the host's Proofkin home put there. The host can be the boss's own
machine. Then, for that boss:

- The WSL agent is on its host's machine: the same machine ID, its resources and its task
  budget, the lowest the Windows agents report (`PROOFKIN_MACHINE_TASKS` or `proofkin agent
  limits --machine-tasks` on Windows; an agent without one doesn't erase it), with the tasks
  and checks of both homes added up. The boss
  places no squad step on either while the two fill that budget and a member on another
  machine can take it; the plan check's warnings, `proofkin machine work off` and `proofkin
  machines` treat them as one machine, and `/peers` says they share a machine.
- The capacity check reviews them as one machine, with the tasks and checks the WSL agent ran
  counted in the machine's last hour, and proposes a machine task budget to the Windows agents
  that don't enforce it yet, which hold it. When the Windows host is the boss's own machine,
  it proposes none to the WSL agent, whose own budget caps only its own tasks.
- The WSL agent's own floors and ceiling stay its own, and so does its own task budget, which
  caps only its own tasks, on the agent itself.
- Tasks count by Proofkin home, so every other agent of a confirmed WSL agent's home gets the
  same machine, though the host's report doesn't name it: an owner's digital worker whose start
  couldn't read the host, say. Its own limits stay its own, and its report adds nothing more to
  the count, so the home's tasks count once, against the host's budget.

What a WSL agent reports can't join it to another machine, nor take from that machine's budget:
a link the host doesn't confirm, a link to a machine the boss doesn't see, a link to a machine
that is itself a WSL guest, and another agent's copy of a guest's report change nothing, and a
guest's own task budget never changes its host's. Both ends need a release with this: an agent
that reports no host, or a host whose agents report no guests, is counted apart, as before.

## Its own work folders

An agent in WSL has work folders of its own, in its distribution, and the link to its host
changes none of them. Under `/mnt/` they cost the checks much of their time:
`proofkin doctor` in WSL says so, and `proofkin setup work-drive` there moves them off it
([what doctor says](doctor-work-folders.md#wsl), [work drive](work-drive.md#wsl)).
