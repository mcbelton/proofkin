# Run: commands and options

Two agents, one of which serves Copilot and Claude to its peers. Sign its profile in and
allowlist the two profiles to each other first (see [Accounts and profiles](accounts-and-profiles.md)
and [Internet P2P](internet-p2p.md)):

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

## Commands

| Command | Description |
| --- | --- |
| `<text>` | Broadcast a chat message |
| `/ask-standin <question>` | Ask your peers' [stand-ins](stand-in.md#stand-in) a question in chat; each peer whose chat allowlist has you answers back to you only (see **Peers and agents ask the stand-in**) |
| `/ask <provider> [--model <name>] [--effort <level>] [--context max\|default] <prompt>` | Run a task locally (needs `--providers`), on that model, [reasoning effort](accounts-and-profiles.md#models) and [context window](accounts-and-profiles.md#models) if given |
| `/delegate <provider>[@peer[:folder]] [--model <name>] [--effort <level>] [--context max\|default] <prompt>` | Run a task on a peer that serves `<provider>` (the named peer, or the first match, where one that can take the task goes before a paused one or, for a Copilot task with a shell, a Windows one [without PowerShell 7](lifecycle.md#a-windows-worker-and-its-shell)), in a folder it shares with you (default: its `data` folder); `--model` picks one of the [models](accounts-and-profiles.md#models) the peer allows (default: its default), `--effort` a reasoning effort it allows, and `--context` a context window (`max`, the default unless the peer's owner says otherwise: the largest the model offers on its provider; `default`: the provider's normal one; a window the peer doesn't allow runs on the largest it allows, and the result says so). `@#squad` gives it to the squad's least busy member that can run it, as a plan step on `#squad` would, and moves it to another member if that one turns it down. `@#any` does the same over every peer on your allowlist, with no squad to create: `/delegate copilot@#any:repo fix the build` goes to the least busy connected peer that shares `repo` and runs Copilot |
| `/plan <file>` | Run a [plan](plans.md#squads-and-plans): steps on peers (`@name`) or squads (`#squad`, or the built-in `#any`), in dependency order |
| `proofkin plans retro off --profile P` | Stop writing [planning lessons](plans.md#plans-learn-from-their-runs) for this profile; use `on` to turn them back on |
| `proofkin plans delegate on\|off --profile P` | Let the boss's model answer your own plan sign-offs, or keep them for yourself (the default); a [project or repository can keep them with you](plans.md#keep-merges-and-sign-offs-with-the-owner) whatever this says |
| `proofkin plans checks local\|ci\|auto --profile P` | Where steps whose work goes to a pull request step run the checks their folder's pull request CI also runs: on the worker (the default), [left to that CI](pull-request-steps.md), or whichever finished them faster |
| `proofkin plans auto-resume off --profile P` | Stop [automatic resumes](plans.md#what-the-boss-does-by-itself) for this profile; use `on` to turn them back on |
| `proofkin plans model-refusal <minutes> --profile P` | For how long placement skips a peer for a model its provider refused when a step's session started there (30 minutes by default; [more](troubleshooting.md#a-peer-whose-provider-refuses-the-model)) |
| `proofkin plans fix-main-first off --profile P` | Stop the boss taking `P0` issues, triaging them and starting their plans ([Fix main first](fix-main-first.md), on by default for an agent that runs plans, off for a worker); use `on` to turn it on, or neither to see whether it is on for that agent and why |
| `proofkin plans merge-queue strict\|off [--batch N] --profile P` | With automatic merges on, merge ready pull requests in turn per repository, each tested on the latest main, up to `N` (4) tested together in one CI run on a `proofkin/queue/<n>` branch, `--batch 1` one at a time ([the merge queue](plans.md#the-merge-queue), the default; a pull request waiting for more than CI lets the next go first, and the next ones ride a train behind a first whose CI runs on its main merge), or as soon as each one's CI passed (`off`) |
| `proofkin plans merge freeze\|thaw --profile P` | [Hold every merge](plans.md#what-the-boss-does-by-itself) of the profile's plans until thawed; thawing keeps pull requests held one by one held |
| `proofkin inbox repo set <repo> --merge owner\|default --delegate off\|default --profile P` | Keep a repository's [merges and sign-offs with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner) (`--merge owner`, `--delegate off`), whatever the boss's `plans merge` and `plans delegate` say, for plans in no project too, or go back to the boss's setting (`default`); an option left out stays as it is. The repository needn't be connected. [The same command](inbox.md#a-repositorys-inbox-settings) sets its Inbox settings |
| `proofkin pr hold\|release <number\|url> --profile P` | Hold a running pull request step's merge (it stays ready; the boss doesn't merge it), or release the hold; needs the profile's web UI running |
| `proofkin release pause --repo REPO --profile P` | [Pause by hand](releases.md#pausing-a-release) the automatic release of linked repository `REPO` (its folder name or `owner/repo`), at any stage before the tag; only a resume by hand ends it |
| `proofkin release resume --repo REPO [--yes] --profile P` | End a pause by hand or a [pause for a fix](releases.md#when-a-check-fails-paused-being-fixed). For a release paused for a fix it asks you to confirm first, with what isn't fixed yet, and then runs the failed check again, never skipping one. `--yes` answers the confirmation, as for a script |
| `proofkin plans cancel-ci-on-conflict on\|off --profile P` | Cancel a plan pull request's queued and running CI while it [conflicts with its base](pull-request-steps.md) (`on`, the default), or leave it running (`off`) |
| `proofkin plans keep-awake plugged-in --profile P` | [Keep the machine awake](plans.md#keeping-the-machine-awake) during work only when plugged in (the default); use `always` or `off` to change this |
| `proofkin plan pause\|resume <plan> [--step S] --profile P` | [Pause or resume](plans.md#plan-pause) a plan running in the profile's web UI, or one of its steps |
| `proofkin runs resume <id> [--start-over STEP]… --profile P` | [Resume a run](plans.md#run-resume) that stopped. A step whose timeout cut its work short goes on from the newest of that work and says so (*Goes on from 87 edits kept on belton-devbox if belton-devbox takes it*); `--start-over STEP` runs that step from nothing instead, and may be given more than once |
| `proofkin checks run <peer>:<folder> <check>… [--branch B] --profile P` | [Run a folder's checks now](#running-checks-on-demand) on its peer, on its default branch or a pull request's branch; the output shows as it comes and the result is kept as an evidence run. Exits 1 if a check fails |
| `proofkin plan move <plan> <step> @peer\|#squad --profile P` | [Move a step that hasn't started](plans.md#plan-move) of a plan running in the profile's web UI to another peer or squad |
| `proofkin project create <name> --repo REPOSITORY [--repo REPOSITORY…] [--order REPOSITORY,…] [--tracker TRACKER] [--merge owner\|default] [--delegate off\|default] --profile P` | Link an app's repositories in a [project](plans.md#projects-an-app-of-several-repositories), in the order their changes land; a plan with `project: <name>` is tracked in its tracker and its pull requests merge in that order. A repository is `owner/repo` (on any host), `host/owner/repo` or an Azure Repos URL; the tracker is `owner/repo`, `host/owner/repo` or `ado:<organization>/<project>`. `--merge owner` and `--delegate off` [keep its merges and sign-offs with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner), and `default` goes back to the boss's setting; replacing a project without them keeps what it had. `proofkin project list` lists them, with that setting, `proofkin project remove <name>` removes one |
| `proofkin machine work off\|on --profile P` | [Keep work off this machine](plans.md#work-off): no squad, `#any` or fallback step goes to an agent on the boss's machine, except a pull request step whose branch is there (`on`, the default, lets it while no other member can run it or start it now, and a step that checks another's work while only the member that did that work can) |
| `proofkin machine install-ci-rust on\|off --profile P` | Let a CI fix on this worker install [CI's Rust toolchain](ci-fix-logs.md#cis-rust-toolchain-3935) and run the failing Rust check with it. Off by default: when versions differ, the round leaves the check to CI instead of claiming it passed. The same switch is in **Settings › This agent › CI's Rust toolchain**. Changing it installs nothing. |
| `proofkin machines --profile P` | The connected peers' machines from the running agent: what each has now, its [last hour](accounts-and-profiles.md#machine-telemetry) of CPU, memory and disk as charts, its work, what each check typically costs there, and peers on older releases with the release to upgrade to |
| `proofkin kb remove plan-lessons --lesson ID --profile P` | Delete one planning lesson, keeping the others; omit `--lesson` to delete the topic |
| `proofkin kb lesson list --profile P` | List the [planning lessons](plans.md#plans-learn-from-their-runs) with their ids, how often later runs confirmed and contradicted each, your marks, and whether the drafter reads it |
| `proofkin kb lesson add <words> --profile P` | Add a planning lesson in your own words (one line, at most 300 characters) |
| `proofkin kb lesson useful\|not-useful\|unmark ID --profile P` | Mark a planning lesson useful (read even when contradicted) or not useful (no longer read), or take that back |
| `proofkin kb lesson pin\|unpin ID --profile P` | Pin a planning lesson (always read, first), or unpin it |
| `proofkin repo lessons [on\|off] --repo R --profile P` | Turn [development lessons](skills.md#development-lessons) on (the default) or off for linked repository `R` (its folder name or `owner/name`); without `on` or `off`, show whether they are on, how they merge and its lessons, with their evidence and state |
| `proofkin repo lessons merge auto\|ask\|off --repo R --profile P` | Set who [merges](skills.md#the-boss-merges-lessons) linked repository `R`'s lessons pull requests: `auto`, the boss once one has been ready for an hour; `ask` (the default), the boss once you approve it in the web UI; `off`, you |
| `proofkin repo deps [on\|off] --repo R --profile P` | Let the boss [take over](pull-request-steps.md#dependency-bots-pull-requests) linked GitHub repository `R`'s Dependabot and Renovate pull requests whose CI fails, and merge those whose CI passes once their diff passes a review (`on`), or not (`off`, the default); without either, show the setting and what the boss did with each. Also in Settings › Merging |
| `proofkin repo deps take N --repo R --profile P` | Take over bot pull request `#N` of `R` now, through the running web UI: the boss drafts and starts a plan that supersedes it, a major version update too |
| `proofkin repo merge-after-review [on\|off] [--limit MINUTES] --repo R --profile P` | Merge linked repository `R`'s pull requests only [after a worker reviewed the head](pull-request-steps.md#merge-only-after-a-workers-review) (`on`), or not (`off`, the default), and set how long a merge waits for that review (60 minutes unless set); without either, show the setting. Also in Settings › Merging |
| `proofkin release auto on --repo OWNER/REPO --workflow NAME --profile P` | Turn the release flow on, waiting for the workflow `NAME` to pass on the bump's merge commit. Repeat `--workflow` for each; without it, the release waits for the workflows the branch's protection requires. Other options: [Releases](releases.md#turning-it-on) |
| `proofkin release auto on --repo OWNER/REPO --allow-protected --profile P` | Allow the [release flow](releases.md#releasing-a-protected-repository) for a protected repository such as `mcbelton/proofkin`, on this boss only: it then tags, publishes and deploys its releases. Only the owner at this machine can use it, in a terminal, and the profile's GitHub account needs the `admin` or `maintain` role there, checked again before each tag and publication. `proofkin release auto off --repo OWNER/REPO --profile P` removes it before the boss's next write. Other options: [Releases](releases.md#turning-it-on) |
| `proofkin release notes set --repo OWNER/REPO --version vX.Y.Z --file notes.md --profile P` | Keep a file's text on this boss as the [notes of that version](releases.md#preparing-the-notes): its automatic release publishes them as written, then lists the merged pull requests they don't name. `show` and `clear`, with the same `--repo` and `--version`, print and remove them. Only the owner at this machine can set or clear them |
| `proofkin repo notify --repo R --profile P` | Show repository `R`'s [messages to code owners](work-iq.md#messages-to-code-owners) in Teams and by mail: each value, where it comes from, what limits it and the last messages. `--project NAME` instead of `--repo` takes each of a project's repositories (not with `test`), and `--json` prints JSON |
| `proofkin repo notify on\|set [--channel TEAM/CHANNEL] [--mention-channel on\|off] [--mail on\|off] [--remind 8h\|off] [--working-hours "DAYS FROM-TO [ZONE]"] --repo R --profile P` | At a terminal: turn them on, once you typed yes to where and as whom they are posted and who sees them (`on`), or change only the values you give, asking the same when messages that are on would reach more (`set`). `--mail on` also sends them [by mail](work-iq.md#by-mail-to-who-can-approve) to those who can approve and whom you confirmed; without a channel, only by mail. Once on, the boss posts one message when a `pr` step waits only for someone else's approval ([when](pull-request-steps.md#when-a-message-is-sent)); `tell=off` on the step stops it for that pull request. `--remind` has [one reminder](pull-request-steps.md#the-reminder) follow after 1 to 40 working hours (`off` unless set), and `--working-hours` says which those are, such as `"mon-thu 08:00-16:30 Europe/Berlin"` (Monday to Friday, 9 to 17 in the boss's time zone unless set) |
| `proofkin repo notify off --repo R --profile P` | Turn them off, keeping the other values |
| `proofkin repo notify reset on\|channel\|mention-channel\|mail\|remind\|working-hours --repo R --profile P` | At a terminal: give one value its default again |
| `proofkin repo notify test [--channel TEAM/CHANNEL] [--mention-channel on\|off] [--mail on\|off] --repo R --profile P` | Mail a made-up message to yourself alone, with these values, without saving them |
| `proofkin repo notify ask URL [URL…] [--send] [--json] --profile P` | Show the message that [asks for the approval](work-iq.md#ask-for-approval-of-any-open-pull-request) of up to 10 open pull requests of one repository, also ones Proofkin didn't open and while its messages are off (it needs a channel, or mail on): what isn't ready, whom it asks, where, who gets a mail and its exact text. With `--send`, at a terminal: post exactly that once you typed yes. The pull requests are only read |
| `proofkin repo notify people list [--repo R] [--json] --profile P` | Show [who you confirmed code owners are](work-iq.md#who-a-code-owner-is), and with `--repo`, how many people in its `CODEOWNERS` are confirmed and which have no address. Refused in a model's step, as it shows addresses |
| `proofkin repo notify people set LOGIN [--host H] --name N [--mail A] [--json] --profile P` | At a terminal: save who a login on a host (github.com by default) is, once you typed yes to whom your organization's directory has with that address. Messages in Teams then mention them, and go to them by mail where that is on; without `--mail`, they only name them |
| `proofkin repo notify people remove LOGIN [--host H] [--json] --profile P` | At a terminal: remove them and delete their address, also from the change history |
| `/squads` | List your squads (the built-in `#any`, every peer on your allowlist, first) and which members are online |
| `/runs` | List saved evidence runs ([EDD with agents](evidence-driven-development.md)) |
| `/approvals` | Show approval requests waiting for you |
| `/approve <n> [note]`, `/reject <n> <why>`, `/changes <n> <what>` | Answer approval request `n` (signed with your key); `/changes` asks for changes, where the request offers it |
| `/tasks` | List your running tasks with their numbers |
| `/cancel <n> [why]` | Cancel your running task `n`; the peer stops the model run and frees the slot. A cancelled plan keeps the optional reason. |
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
[automatic resume](plans.md#what-the-boss-does-by-itself) can pick up the interrupted runs.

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

## Schedules, monitors and incidents

Choose the profile with `--profile NAME`. Each list says when it has nothing to show.

- `proofkin schedule add|list|pause|resume|remove` manages [scheduled plans](plans.md#scheduled-plans).
  `schedule list` shows the next run, last verdict and earlier results, or points to
  `schedule add` when the list is empty. For **Run now** and **Edit**, use
  **Schedules** in the web UI. **Run now** asks the running agent to start the plan so
  it can prevent overlapping runs. **Edit** keeps the last run; `schedule add` with the
  same name replaces the schedule instead. A plan with a step that waits for a person (a
  sign-off by someone, or a merge held or left to the owner) stalls its schedule, which skips its
  slots meanwhile, so `schedule add` refuses it and names the step unless you pass
  `--confirm-waits`. A sign-off the profile delegates to the boss's model doesn't need it.
- `proofkin monitor add|list|remove` manages checks that run regularly. An empty
  `monitor list` points to `monitor add`. Pass the check's name, not its command:
  `--check health` selects the check defined by `proofkin share add … --check health=COMMAND`.
  Removing a monitor closes its open incidents.
- `proofkin ops report` summarizes health. `proofkin ops incidents` lists incident events
  oldest first. Both look back 24 hours by default. If there are no events, the list
  names the time window. Use `--hours 48` to look back two days.

## Audit log

An agent started with `--serve` records every task a peer asks it to run, accepted or
refused, in the profile's `audit.jsonl`: peer name and key, provider (or `team` for a
[team step](plans.md#team-steps-handing-work-down-a-level)), the access the task got, outcome
(`done`, `failed`, `cancelled`, `refused`), whether its step's timeout cancelled it, duration,
any error, and what the task is part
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
its run, head and GitHub account. When the [stand-in](stand-in.md#stand-in) decides a question from
Teams or a peer, the log notes only that it did, when, and the kind of decision (`skip`,
`take-message` or `answer`): who asked, what, and the reply stay in the stand-in's own log.
A task or turn sent with [images](web-ui.md#attachments-in-a-message) names each one in its entry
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

`--limit N` shows more entries and `--json` prints the raw lines. `--search`, `--kind`, `--by`,
`--from`, `--since` and `--until` search and filter the log, and `--before` pages back through
it, as the web UI's `GET /api/audit` does; `GET /api/runs` searches and pages the evidence runs,
and the Tasks pane's Evidence runs and Audit log use both, with a **Load older** button
([Searching evidence runs and the audit log](runs-and-audit-search.md)).

The boss also writes a line in the profile's `audit.jsonl` for each knowledge topic or skill of
yours that a plan step's prompt takes to a peer, once the step's task is sent (#1551): within
its [sharing scope](knowledge-sharing.md), or approved beyond it. The line names the topic
or skill by name, size and SHA-256, never its text, with the peer and its key, the step and
run, its scope, and who approved it beyond its scope (`you`, or `boss (delegated)`) with the
scope an approval widened it to. Each one a sign-off shows a peer approver gets a line too.
`proofkin audit` and the web UI's audit log say it in words:

```text
2026-12-08 10:15:02  Shared topic glossary (812 characters, SHA-256 0a1b2c3d4e5f…, scope own) with bob for step build of run 20261208-101500-48213: approved by you
```

Each [pause or resume of a plan or of one of its steps](plans.md#plan-pause) writes a line to
`audit.jsonl` and says the same in the activity (#4359), as a merge hold does. The line records
the plan and its run, the step if the pause or resume was of one step, what it held or
released, who did it and where the request came from: the web UI (with its page, Tasks or
Lead, when it says), the CLI, the API, a lead session or an Idea. The web UI, its page, the CLI
and the API are as the request reports them, not proof that a browser or the CLI sent it: a
script with the agent's link can get a session too. `proofkin audit` and the audit
export show these lines as they show merge holds. A pause refused because it is already paused,
or a resume of what isn't paused, writes none.

```text
2026-12-08 11:02:10  Paused plan 4477 (from the web UI, Tasks page): no step starts until you resume it.
2026-12-08 11:20:41  Resumed plan 4477 (from the CLI): its steps can start again.
2026-12-08 11:31:07  Paused step build of plan 4477 (from lead session "Fix the build"): it doesn't run until you resume it.
```

In the raw line (`proofkin audit --json`, and the export's record) the pause record has
`plan_pause` (`pause` or `resume`), `by` (`you`, `peer LOGIN` for another GitHub account you let
use the web UI, a lead session by its title, or `a token` for a request with the agent's own
link, as the CLI's), `from` (`web_ui`, `command_line`, `api`, `lead` or `idea`), `plan`, `run`
and `held`. The export's `requester` is you for your own and your lead sessions' pauses, and
`null` for another account's or a token's. The record has `step` only for one step, and `place` only when the
web UI named its page (`{"page": "tasks"}` or `{"page": "lead"}`) or for an Idea
(`{"idea": "idea-3"}`).

### Sending the audit log to one place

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
  `github`. An old key a [key rotation](internet-p2p.md#rotating-and-revoking-keys) replaced goes as its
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

### Work IQ audit file and budgets

Every call to [Work IQ](work-iq.md) (Microsoft 365 work context), whether it is done,
failed or refused, is one line in the profile's `workiq-audit.jsonl`: time, tool, purpose (a
step of a run with the run id, a knowledge import, a gateway task, `doctor`, a command, a
chat question (`chat-ask`), a chat answer's card (`chat-action`: the read of its item, or its
change), a search for people from Chat (`people-search`), a check of someone a mail to code owners
goes to (`people-check`), a sign-off's `notice`, with its run
and step when it has them, a test of the
[messages to code owners](work-iq.md#messages-to-code-owners) (`approval-message`), the
`stand-in`, or the [Inbox](inbox.md)'s `inbox`),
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
`stand-in`, like its reads of your automatic replies) and the Inbox's (purpose `inbox`) have
their own budget of 600 a day instead, searches for people (purpose `people-search`) have
one of 100 a day, checks of the people a mail to code owners goes to (purpose `people-check`)
have one of 500 a day, and `workiq usage` leaves them all out.

```text
> proofkin workiq usage --profile alice
> proofkin workiq budget --per-day 500 --per-run 40 --profile alice
> proofkin workiq changes on --profile alice
> proofkin workiq changes on --wait 3m --profile alice
```

`budget` keeps a limit you leave out, and saves them in `profile.json` (`workiq_budget`).
`changes on|off` lets the profile's plans make the Microsoft 365 changes you sign off, a
digital worker's tasks for you make each change you sign off (in a folder whose `workiq`
server has `--changes`, see [Work IQ as a tool for tasks](security-model.md#work-iq-as-a-tool-for-tasks-mcpworkiq)),
and a chat answer's cards make the change you press their button for (see
[Next steps from an answer](work-iq.md#next-steps-from-an-answer)),
or stops them (`workiq_changes`; off by default, see [Making Microsoft 365 changes in a
plan](plans.md#making-microsoft-365-changes-in-a-plan-workiq-apply)). `--wait` sets how long such a
task's change waits for your sign-off, in awake time: 1 to 10 minutes, as `5m` or `5`
(default 5; `workiq_changes.wait_minutes`).
`proofkin workiq agents --profile alice` lists the declarative agents Work IQ offers (name
and id), for `agent=` on [`@workiq` steps](plans.md#asking-microsoft-365-in-a-step-workiq).

### Sign-off notices in Teams or mail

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

### Checking that Proofkin can post in a Teams channel

```text
> proofkin workiq check-writes --account you@contoso.com --channel "Payments/Releases" --profile alice [--json]
```

Work IQ lists creating a message in a channel, but only a real post shows whether your tenant's
policy lets it through. This posts one, once you typed `yes`, at a terminal, to exactly what it
will post, where and as whom, and says what Work IQ answered. The message stays in the channel.
See [Checking a Teams channel](work-iq.md#checking-a-teams-channel).

### Checking the Work IQ connection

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

### Checking that a write works: `workiq check-writes`

```text
> proofkin workiq check-writes --account you@contoso.com --mail --chat <id> --status --profile alice
```

A live check that Proofkin's writes through Work IQ work, only on surfaces of your own: a mail
to your account's own address (`--mail`), a message in a Teams chat you name (`--chat`) and your
Teams status message (`--status`), any of them. Each write is read back and cleaned up, and the
command exits with 1 unless every write was. See [Work IQ: Testing](work-iq.md#testing).
`--channel` is a check of its own, whose message stays in the channel
([above](#checking-that-proofkin-can-post-in-a-teams-channel)).

### Doctor and GitHub CLI accounts

([#4634](https://github.com/mcbelton/proofkin/issues/4634).) For a profile that uses an account
of the GitHub CLI, `proofkin doctor` adds `gh` lines. They are information, never a failure:

```text
  gh      boss           octo on github.com: this agent reads the token from gh each time it uses it, so a new one needs no restart; the token it gives now expires 2027-01-15 09:00:00 UTC
  gh      boss           expiring_credentials is enabled: new gh sign-ins on this machine expire and are renewed by gh (it says nothing of the ones gh has)
```

- The expiry is the one GitHub sends with its answers
  (`GitHub-Authentication-Token-Expiration`). Without it, the line says nothing of an expiry.
- `expiring_credentials` is gh's own setting (`gh config get expiring_credentials`), for the
  sign-ins it adds from then on. A gh that doesn't know the setting has no such line.
- When gh gives no token, the line ends with gh's reason. How agents take turns to ask gh is in
  [Repository accounts](repository-accounts.md#when-gh-renews-a-sign-in).

### Doctor and Rust toolchains

([#3935](https://github.com/mcbelton/proofkin/issues/3935).) Each Rust check records the
`rustc` and `cargo clippy` versions it ran with in its result, so a result says which
toolchain passed it. `proofkin doctor` warns on a worker whose `rustc` is behind the release
CI last used for one of its shared repositories (read from a failed job's log by a
[CI-fix round](ci-fix-logs.md#cis-rust-toolchain-3935)), or behind the repository's
`rust-toolchain.toml`. The line names the worker, its `rustc` and the release it is behind,
for example that a worker has 1.100.1 while CI ran 1.101.0. It is a warning: it doesn't fail
the doctor and installs nothing. A CI fix installs
CI's toolchain only on a worker whose owner turned on `proofkin machine install-ci-rust`.
The Peers list shows the same warning on that worker's card.

### Doctor and the tools a model's shell needs

([#4895](https://github.com/mcbelton/proofkin/issues/4895).) `proofkin doctor`, and each worker
that runs Copilot tasks when it starts, ask every tool for its version **in the model's
sandbox**, not beside it, so a tool that starts in your terminal but not there shows up. Each
tool gets one line: `OK` with its version, or `MISS` with why and the one command or sentence
that helps. For example:

```text
  Tools a model's shell needs, as they answer in its sandbox:
  OK   PowerShell 7           7.7.1 (brought by Proofkin, 256 MiB)
  OK   Node.js                24.18.0
  OK   Python                 3.12.10
  OK   Git                    2.56.1.windows.1
  MISS Rust                   not found (only Rust work needs it): install Rust with rustup (https://rustup.rs)
```

- **The tools:** Node.js, Git and Rust, and on Windows also PowerShell 7, which is the shell
  itself, Python, and MSVC and the Windows SDK for Rust work. A line gives the size of a copy
  Proofkin brought; any other is the machine's own. The tools a repository names for its own
  work aren't in these lines.
- **The same report elsewhere.** A worker tells it to its boss: its **Details** on the Peers
  page show it, and the boss goes by it when it places a step: a Windows worker without
  PowerShell 7 isn't given a Copilot step with a shell
  ([lifecycle](lifecycle.md#a-windows-worker-and-its-shell)).
- **Doctor installs nothing.** `proofkin doctor` only checks; on Windows `proofkin setup` brings
  PowerShell 7, Node.js and Python when they are missing, and `proofkin setup --no-tools` only says so.
- **Ready.** On Windows a missing PowerShell 7 or Git counts against doctor's **Ready.**; Node.js,
  Python and the Rust tools don't, as only their own work needs them. On Linux and macOS, where nothing
  is brought, the lines don't change that verdict.
- **What each `MISS` means** and what helps: [troubleshooting](troubleshooting.md#a-tool-a-models-shell-needs-is-missing).

### Doctor and project tools

([#5035](https://github.com/mcbelton/proofkin/issues/5035); the design is
[Versions per project](versions-per-project.md).) One repository can hold several projects that
need different versions. `proofkin doctor --profile <name>` says for each project folder of each
shared folder, and for each tool, which file asks for which version and whether this machine's
own copy fits. For example, for a folder shared as `suite`:

```text
  Versions the project folders of profile boss ask for, and whether this machine's own fit:
  MISS dotnet suite/platform  platform/global.json says 8.0.100; this machine has no .NET SDK on PATH
  MISS python suite/runtime   runtime/pyproject.toml (requires-python) says >=3.11,<3.12; this machine's Python 3.13.1 doesn't fit
  OK   node suite/web         web/.nvmrc says 20; this machine's Node 20.20.2 fits
                              web/.nvmrc says 20, web/package.json (engines.node) says >=22; the first counts
  OK   python suite/runtime/tool runtime/tool/.python-version says 3.13; this machine's Python 3.13.1 fits
```

- **Only information.** The lines don't change doctor's verdict or its other lines, such as
  [other stacks' tools](lifecycle.md#other-stacks-tools). Nothing is installed.
- **What a file says is shown as written.** A range such as `>=20` stays a range. What can't be
  compared (`lts/iron`, `$(Framework)`, a URL in `packageManager`) has neither `OK` nor `MISS`,
  even when the tool is missing, and no version is guessed for it. Such a URL isn't shown, as it
  may hold a password or a token.
- **A prerelease isn't its release.** An SDK `9.0.100-preview.1` doesn't meet a pin of `9.0.100`.
  A minimum such as `rust-version` takes one: Rust `1.92.0-nightly` meets `1.92`.
- **The machine's own** is what `PATH` finds. For Rust that is rustup's default toolchain; the
  Rust lines above it say whether the one a folder pins is installed.
- **Nothing of the repository runs.** Its files are only read, and links in it aren't followed.

Within one folder, the first file in this order counts:

| Tool | Files, in order |
|---|---|
| Node.js | `.nvmrc`, `.node-version`, `package.json` `devEngines.runtime`, `.tool-versions`, `mise.toml`, `engines.node` |
| npm, pnpm, Yarn | `packageManager`, `devEngines.packageManager`, `engines.<name>`, else the lockfile's manager |
| Python | `.python-version`, `.tool-versions`, `mise.toml`, `requires-python` |
| .NET | `global.json`, else `TargetFramework(s)` in the `.csproj` files, then `Directory.Build.props` |
| Rust | `rust-toolchain.toml`, `rust-toolchain`, `rust-version` as the minimum |
| Go | `go.mod`, then `go.work`: in each `toolchain`, else `go` |
| Java | `.java-version`, `.tool-versions`, `mise.toml` |

- **Each tool on its own** comes from the nearest folder upward that asks for it, up to the top of
  the shared folder. A folder that names its package manager has only that one: `engines.npm`
  beside a named pnpm asks for nothing.
- **Files that disagree** are named in a line below, as for `suite/web` above.
- **`mise.toml` and `.tool-versions`:** only a plain version is taken, not `latest`, an alias, a
  template, a path or an address.
- **Java:** `8` and `1.8` are the same version.
- **.NET:** `global.json` follows its `rollForward` (`latestPatch` when it has none), and counts
  for the folders below it too. Without one, the SDK must build the highest target framework,
  and the line names the project file that has it, with that file's own targets.
  .NET Framework (`net48`) asks for no SDK.
- **Where it doesn't look:** `.git`, `node_modules`, `.venv`, `target`, `vendor`, and what the
  repository's `.gitignore` files and `.git/info/exclude` name, even a tracked file. It reads at
  most 200 project folders, 8 levels below the top, and 256 KiB of a file. Doctor names each limit
  it met and each file it couldn't read.

## Cancelling tasks

`/cancel <n>` (or **Cancel** in the web UI) stops a task you started. For a delegated task
the peer is told to stop: it aborts the Copilot session (or the Claude/Codex run) and stops
any checks it was running. It cleans up [eligible leftover processes](security-model.md#the-shell-sandbox-full)
before removing the worktree, frees the task slot, and records the task as `cancelled` in its
audit log. A dropped connection isn't a cancellation; see [Internet P2P](internet-p2p.md) for
the task grace and stop messages.

## Running checks on demand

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

## End-to-end UX tests (`e2e`)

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

For a folder whose check is `e2e=node scripts/e2e-changed.mjs`
([#5195](https://github.com/mcbelton/proofkin/issues/5195)), the same line also gives the exact
Playwright version that the folder's `e2e/package-lock.json` asks for:

```text
  OK   e2e (Playwright)       node v22.12.0; browsers: chromium-1140; app: e2e/package-lock.json asks for Playwright 1.58.2
```

It is `MISS`, with each reason, when the script or the lockfile is missing, when the lockfile
can't be read or locks no exact `@playwright/test` version, or when the machine lacks the Node.js
version `e2e/package.json` asks for, npm, Cargo or Chromium. Doctor installs nothing and doesn't
use the network: it doesn't check that the installed Chromium is the build that version uses, nor
that a missing package could be downloaded.

## Performance tests (`perf`)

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
`performance` in the tracker the run is tracked in: the one its repository maps to, else the
profile's tracker for a repository on its host. The
[privacy guard](lifecycle.md#the-trackers-privacy-guard) holds them as it holds the run: fixes from a
private repository aren't filed in a public tracker, nor from a repository on another host
than the tracker's unless you mapped it there, and the error says why, with its fixes. Nothing
is filed about a run that isn't tracked, or is tracked in Azure Boards. Each issue says what
is slow, the cause, where and the fix, and names the run, branch and commit it came from. A
fix already filed links to its issue instead. The charts are SVG
images with a text alternative and a title for each bar, so the table and the charts say
the same thing. The section can be reached with the keyboard, follows the page's theme
and keeps WCAG AA contrast in both. `GET /api/runs/{id}/perf` returns the reports, and
`POST /api/runs/{id}/perf/issues` with `{"report", "fixes"}` files the fixes.

**Prerequisites.** The peer needs the tool the check runs ([k6](https://k6.io), or the
language's benchmark harness) and the service running, if the test calls one.

## Options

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
| `--access <MODE>` | `read-only` | Most your own tasks may do there: `read-only`, `workspace-write` (edit files) or `full` (also shell). Peers' access is set per peer and folder ([Shared folders](security-model.md#shared-folders)) |
| `--bridge <PATH>` | `bridge/index.mjs` in this repo (env `PROOFKIN_BRIDGE`) | Node bridge script |
| `--ui` | off | Open the [web UI](web-ui.md) instead of the terminal prompt |
| `--ui-port <PORT>` | reuse the profile port | Port for the web UI on 127.0.0.1 (needs `--ui`); `0` picks a free port |
| `--ui-listen <IP>` | `127.0.0.1` | Address the web UI listens on (needs `--ui`). Another, such as `0.0.0.0`, only in a container behind a reverse proxy ([Host on a VPS](web-ui.md#host-on-a-vps-container-image)): then only requests from the container itself count as this computer's |
| `--no-open` | off | Don't open a browser at startup (needs `--ui`) |
| `proofkin open --profile <NAME> [--print]` | open a browser | Open a running agent's web UI or print its current link |
| `proofkin open --print --host <HOST> --profile <NAME>` | | Print the web UI's address through a host it also answers at: `https://<HOST>/`, where tabs sign in with GitHub, or the link `https://<HOST>/#t=…` for a host added with `--no-github-sign-in`; refuses a host that isn't allowed |
| `proofkin open --sign-out --profile <NAME>` | | Sign out every tab for the profile and report how many sign-ins were forgotten |
| `proofkin ui hosts add\|remove\|list <HOST> [--no-github-sign-in] --profile <NAME>` | none | Exact host names the web UI also answers at, such as a private Dev Tunnel's ([Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)) |
| `proofkin ui github-app [<CLIENT_ID>\|--clear] --profile <NAME>` | none | The GitHub OAuth app tabs at those hosts sign in with (device flow, no secret); without an ID it prints the current one |
| `proofkin ui github-users add\|remove\|list [<LOGIN>] --profile <NAME>` | the profile's own github.com account | GitHub accounts that may sign in there besides the profile's own |
| `proofkin ui tunnel status\|setup\|start\|stop\|check\|replace\|remove [--yes] --profile <NAME>` | none | Through the running agent, as **Settings** › **Remote access** does: set up a private Dev Tunnel to the web UI and allow its host, host it as a supervised child process, check it end to end, replace one whose port the relay wedged, or remove it (replace and remove need `--yes`) ([Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)) |
| `proofkin ui health --port <PORT>` | | Check that the web UI on this computer's port answers (exit 0, or 1 with why), sending no token: the container image's health check |
| `proofkin github copilot-review on\|off --profile P` | `off` | Ask GitHub Copilot to review pull requests this profile's plans open and update, on any of its owner's own peers |
| `--no-tools` | off | With `proofkin setup` on Windows: download no PowerShell 7, Node.js or Python, only say which this machine lacks ([install](install.md#the-tools-a-models-shell-needs-on-windows)). An agent's start goes by its [`bring_tools` setting](settings.md#bringing-the-tools-a-models-shell-needs-bring_tools) |

Subcommands: `proofkin auth login|status|logout`, `proofkin peers id|allow|list|usage|caps|remove`,
`proofkin invite`, `proofkin join`,
`proofkin share add|list|tasks|remove|team`, `proofkin mcp add|import|list|pause|resume|remove`,
`proofkin plugin add|discover|list|show|update|enable|disable|remove`, `proofkin worker create|list|remove|memory`,
`proofkin squad create|list|remove`, `proofkin runs list|show|verify|resume|stats`, `proofkin kb list|show|add|remove|search|learn`,
`proofkin playbook list|explain|show`, `proofkin schedule add|list|pause|resume|remove`, `proofkin skill list|show|add|import|remove`, `proofkin agent list|show|add|remove`, `proofkin factory templates|new|match|list|show|edit|check|build|evaluate|report|init|delete`, `proofkin github login|grant|status|logout|copilot-review`, `proofkin models list|default|allow|effort`,
`proofkin repo create|link|connect|show|list|sync|branches|pr|add-ci|unlink|lessons|deps|notify|merge-after-review`, `proofkin idea new|list|show|pause|resume|redo`, `proofkin start`, `proofkin network show|set|clear`, `proofkin tracker link|list|status|items|add|sync|unlink`, `proofkin release auto|pause|resume|notes|publish`, `proofkin monitor add|list|remove`, `proofkin ops report|incidents`, `proofkin spec check|init|import`, `proofkin design init|render`, `proofkin connect`, `proofkin ui hosts add|remove|list`, `proofkin ui github-app`, `proofkin ui github-users add|remove|list`, `proofkin ui tunnel status|setup|start|stop|check|replace|remove`, `proofkin ui health`, `proofkin audit`, `proofkin profile delete|set`, `proofkin setup [--registry <mirror>] [--no-tools]` (on Windows it first
[downloads PowerShell 7, Node.js and Python](install.md#the-tools-a-models-shell-needs-on-windows) if the machine lacks them; `--no-tools` only says which are missing), `proofkin setup work-drive`. `PROOFKIN_HOME` moves the profiles folder
(and uses a separate credential store namespace). `PROOFKIN_WORK_DIR` moves the worktrees and
clones of the profiles that set no [work folder](work-folder.md) of their own.
`PROOFKIN_SCHEDULE_TICK_SECS` sets how
often an agent looks for due schedules (default 30), and `PROOFKIN_TASK_GRACE_SECS` how long
ordinary tasks wait for a peer that dropped off to come back (default 60, see
[Cancelling tasks](#cancelling-tasks)). For tests only, `PROOFKIN_TEST_WORKIQ_URL` and
`PROOFKIN_TEST_ENTRA_URL` point Work IQ and its sign-in at fakes on this machine; they take
only a loopback address such as `http://127.0.0.1:8080` and refuse anything else, so no token
can go elsewhere. Each setting also works under its
name from before the rename (`P2PAGENTS_HOME`, ...).

`proofkin share remove`, `share add` again for the same name (a new path, access, checks or
worktrees) and `share tasks` change the folder on each of your
[digital workers](accounts-and-profiles.md#digital-workers) that has the folder: removing a
folder takes it off them, moving it moves theirs, and lowering its most access lowers theirs,
never above yours. Its checks, worktrees and task limit follow. An MCP server or tool the
folder no longer offers goes from their copy, tighter limits on one (`mcp peers`, its least
access and argument rules) apply there too, and one you pause is paused there until you resume
it. One you add isn't added to it, and raising your access doesn't raise a worker's. The feed
names the workers changed. A running worker applies the change within seconds, and one
that isn't running has it when it next starts. `share remove` and `repo unlink` say to restart a
running worker that doesn't confirm it. As a worker starts, a copy that still has more
access than your share drops to yours, and the feed says so.

### Peer and squad changes beside a running agent

A command saves its change to the profile's `peers.json` or `squads.json` in its own process, and
a running agent of the same profile keeps its own copy in memory. So after the change is saved,
the command leaves the running agent a request, and the agent reads what was saved and uses it
within a few seconds
([#4420](https://github.com/mcbelton/proofkin/issues/4420)). The agent's next save keeps the
change, so it isn't undone. The request carries no trust: it never sets `own` or a squad, which
the agent reads from the saved files, so nothing a peer sends or asks can set either. The
command ends with one of three lines:

- *The running agent uses it now*, with where: nothing is left to do. For `peers own` and
  `squad create` and `squad remove` it is the agent's web UI (`/api/state`), plan checks,
  placement and topic sharing ([sharing scopes](knowledge-sharing.md#1-the-scopes)); `peers own`
  also the peer's next task, and a connected peer sees the folders it may use now.
- *No agent is running for profile 'P': the change applies when it next starts.*
- *The running agent didn't confirm that it uses the change* and why: it is saved, but the agent
  may still use what it had. Restart the agent to apply it. An agent that doesn't know the
  request, one from before it, gives this answer, so restart it after any of these commands
  before you count on the change.

What each command does beside a running agent:

| Commands | What the running agent does |
|---|---|
| `peers own`, `squad create`, `squad remove` | Uses the mark or the squads within seconds, as above |
| `peers ignore`, `peers remove` | Closes the peer's connections and refuses new ones; for `remove`, the tasks it gave the peer stop too. These take trust away: if the agent doesn't confirm, restart it, because until then it may still serve the peer |
| `peers revoke` | Closes the peer's connections and tells it. If it doesn't answer, the command asks again as `peers ignore` does, and says to restart the agent if that isn't confirmed either |
| `peers machine-readings`, `peers github` | Uses the setting in what it sends or shows of the peer |
| `peers allow` | Already asks the agent: it applies it from the peer's next task |
| `worker create` | The owner's agent lets the worker in |
| `worker remove`, `profile delete` of a worker | The owner's agent drops the worker from its allowlist and squads, also from squads it still uses while the squads file is missing; no squads file is made if the owner had none |
| `repo create --worker`, `repo connect`, `repo unlink`, `share remove`, `factory deploy`, `factory rollback` | A running worker uses the folders its owner may use now. Each says to restart a worker that doesn't confirm it |
| `peers pause`, `resume`, `online`, `offline`, `mine`; `peers control`, `upgrades`, `devbox-wake` | Nothing to ask: the agent reads the pause settings again every second and the others from the file when it uses them |
| `factory publish`, `retire` | Refuse while the agent runs |
| `factory evaluate`, `join` | Hold the profile's instance lock while they change it |

Not covered: the web UI's new-repository and idea flows still tell you to restart a running
worker, and the web UI's worker edits don't notify one. Allowing an existing name again with a
new key drops the old entry but leaves its connection open.

The [whole-page tests](web-ui.md) use `PROOFKIN_TEST_NOW=1738324800000` (Unix milliseconds,
noon UTC on 31 January 2025) for the fixture, page and test agent. The command ignores this
setting unless built with `test-peers` and running with stand-in peers, `--network local`
and both the agent and web UI listening on loopback.
