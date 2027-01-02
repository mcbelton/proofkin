# Troubleshooting plans, peers and pull requests

This guide says where to look when a plan step fails, stalls or is slow, and what to do.
It is for any owner of a boss and its workers. For install, sign-in and connection
errors, see [Install, sign-in and connection errors](#install-sign-in-and-connection-errors) at
the end of this page.

In the examples, `boss` is the boss's profile, `worker` a worker's profile and `app` a
folder the worker shares. Use your own names.

- [Where to look first](#where-to-look-first)
- [What the messages mean](#what-the-messages-mean)
- [Did it resume?](#did-it-resume)
- [A worker that can't build](#a-worker-that-cant-build)
- [A tool a model's shell needs is missing](#a-tool-a-models-shell-needs-is-missing)
- [A test the sandbox blocked](#a-test-the-sandbox-blocked)
- [A shell command that was refused](#a-shell-command-that-was-refused)
- [A command that is told as blocked by the sandbox](#a-command-that-is-told-as-blocked-by-the-sandbox)
- [A step or round without the checks tool](#a-step-or-round-without-the-checks-tool)
- [A test that fails at its git clone in the sandbox](#a-test-that-fails-at-its-git-clone-in-the-sandbox)
- [A worker short of disk space](#a-worker-short-of-disk-space)
- [A worker whose builds run slow](#a-worker-whose-builds-run-slow)
- [Faster builds on a Windows worker](#faster-builds-on-a-windows-worker)
- [How long CI takes](#how-long-ci-takes)
- [Commits the boss adds to a pull request](#commits-the-boss-adds-to-a-pull-request)
- [When GitHub fails during a round](#when-github-fails-during-a-round)
- [When a round's model times out](#when-a-rounds-model-times-out)
- [A peer's GitHub warning](#a-peers-github-warning)
- [A peer whose provider refuses the model](#a-peer-whose-provider-refuses-the-model)
- [Why is my pull request waiting in the merge queue?](#why-is-my-pull-request-waiting-in-the-merge-queue)
- [Why is my pull request waiting for the base branch's rules?](#why-is-my-pull-request-waiting-for-the-base-branchs-rules)
- [A tracked run's step issues](#a-tracked-runs-step-issues)
- [Slow work and overload](#slow-work-and-overload)
- [Moving a step to another peer](#moving-a-step-to-another-peer)
- [Plan check messages](#plan-check-messages)
- [A schedule that says "done · nothing proven"](#a-schedule-that-says-done--nothing-proven)
- [A release that is paused or needs you](#a-release-that-is-paused-or-needs-you)
- [After a deploy or upgrade](#after-a-deploy-or-upgrade)
- [Reaching the web UI remotely](#reaching-the-web-ui-remotely)
- [Install, sign-in and connection errors](#install-sign-in-and-connection-errors)
  - [Getting a stack from a hung agent](#getting-a-stack-from-a-hung-agent)

## Where to look first

Read what the boss already knows before you change anything.

| Where | What it tells you |
| --- | --- |
| The step's card under **Tasks** | Its status (**Running**, **Waiting**, done or failed) and its progress line, such as `attempt 2 of 3: running check test (3 of 4); fmt failed, clippy passed`. A waiting step says what it waits for; hover **Waiting** to see it. Once its task runs, a step with a `timeout=` says how much of its timeout it has used (`Timeout: ran 16 min of its 1 h`), and the time its checks ran after its model, which doesn't count (`Timeout: ran 52 min of its 1 h; checks 14 min, counted apart`). A pull request step folds its last round's report under **Last maintenance round**. |
| The feed's **Activity** view | What the agent did, in order, each line with its time: steps sent and ended, peers that came and went, resumes, merges, upgrades. The terminal prints the same lines. |
| The evidence run (**Evidence runs**, then the run) | How each step ended, with its signed result, its checks and their output, and the runs it resumes or is resumed by. |
| `GET /api/state` | `tasks` (each step's card, with its progress), `feed` (the Activity lines), `peers` (each connected peer's `version`, `load`, `machine` and `housekeeping`), `approvals`, `me` (this agent, with its `version`), and `seq` (the snapshot's watermark for `/api/events`, whose sequence numbers start over on agent restart). |
| `GET /api/inbox`, `GET /api/standin/log`, `GET /api/standin/queue` and `GET /api/standin/digest` | Each collection with its version. `?since=<version>` answers only what was added, changed or removed since, and `304 Not Modified` (with `ETag` and `If-None-Match`) answers when nothing changed. `/api/events` says which collection changed, with its version and the changed items ([more](web-ui.md#changes-drive-the-updates-not-a-timer)). |
| `GET /api/runs` and `GET /api/runs/{id}` | The saved runs, newest first; one run's `summary` (with `resumes` and `resumed_by`), its `report`, its `pull_requests`, `can_resume` for the **Resume…** button, and `resume_refused`, why an unfinished run that is still going, being resumed or another agent's can't be. `GET /api/runs` searches and pages them, back to the first ([Searching evidence runs and the audit log](runs-and-audit-search.md)). |
| `GET /api/runs/{id}/resume-preview` | What resuming it would reuse and run, whether to check other places (`placements_pending`), or why it can't be resumed (`refused`). |
| `GET /api/runs/{id}/resume-preview/placements` | Other peers and folders the steps can use now; with `?step=`, and optionally `model=` and `effort=`, only that step's, on them. Set `PROOFKIN_DEBUG_RESUME=1` on the boss to log where the two requests spend their time ([more](#a-slow-resume-preview)). |
| `GET /api/audit` | The audit log, newest first, 50 entries at a time, searched by words, kind, who, where from and time, and paged back to its first entry ([Searching evidence runs and the audit log](runs-and-audit-search.md#get-apiaudit)). |
| `proofkin runs stats`, `GET /api/runs/stats` and the web UI's **Performance** view (under **Evidence runs**) | Where each plan run's time went (the plan's waits, slot and hourly-limit waits, member waits, the model, each check, CI), largest first, its premium requests by step, where its models spent their time (tool calls by kind and shell class, model turns with provider retries and rate-limit waits, the members' load, checks' build apart from run; [more](run-ledger.md#time-inside-a-model-attempt)), its bottleneck flags with the plan change each suggests, and the tasks per day and per member, from the runs' ledgers ([Stats](run-ledger.md#stats), [Bottleneck flags](run-ledger.md#bottleneck-flags), [what each flag suggests](plan-conventions.md#what-a-runs-bottleneck-flags-suggest)). |
| The run's folder | `run.json` in `~/.proofkin/profiles/<profile>/runs/<id>/` (or `$PROOFKIN_HOME/profiles/<profile>/...`): the signed record, with `resumes` and `automatic_resume`. |
| The plan record on GitHub (tracked runs) | One comment on the run's issue, headed `📋 Plan <N> · run <id>`, that the boss edits as steps go, at most every 30 seconds: each step's row with its status, start and end, result, pull request and merge commit, the runs it resumes and the verdict. A step's issue gets `▶️ Plan <N> (run <id>) works on this in step <step> …` when the step starts, and `✅ Plan <N> (run <id>) passed and pull request #<PR> merged, so step <step> is done: …` if its run closes it once its pull requests merged ([more](#a-tracked-runs-step-issues)). A record over GitHub's comment limit says what it left out; the run's folder has it all. |

The API answers at the web UI's own address, with the link's token as a bearer. Print the
link with `proofkin open --print --profile boss`, and use the part after `#t=`:

```powershell
$token = "<the part after #t=>"
Invoke-RestMethod http://127.0.0.1:<port>/api/state -Headers @{ Authorization = "Bearer $token" }
Invoke-RestMethod http://127.0.0.1:<port>/api/runs/<run-id> -Headers @{ Authorization = "Bearer $token" }
```

On the terminal prompt and the command line:

| Command | What it shows |
| --- | --- |
| `/peers` | Connected peers and their versions, and which share a machine: `Machine 1a2b3c4d (shared with ...): 2 tasks running, 1 check running, 0 checks waiting for a slot` |
| `/tasks` | Tasks and their progress |
| `/runs` | Saved runs |
| `/approvals` | Sign-offs, and approvals to share your knowledge beyond its scope, waiting for you |
| `proofkin runs list --profile boss` | Saved runs, newest first |
| `proofkin runs show <id> --profile boss` | A run's evidence report, which names the run it resumes |
| `proofkin runs verify <id> --profile boss` | Checks every signature in a run |
| `proofkin audit --profile boss` | The audit log |
| `proofkin squad list --profile boss` | Squads and their members |
| `proofkin doctor` | Sign-ins and tools on this machine; whether the tools a model's shell needs answer in its sandbox ([more](#a-tool-a-models-shell-needs-is-missing)); for each profile whether this machine is company-managed (and how it knows) and its Dev Box ([more](work-repositories.md#is-the-machine-company-managed)); where each profile's worktrees, clones and toolchain caches are for this OS, with what a bad place costs the checks ([A worker whose builds run slow](#a-worker-whose-builds-run-slow)); with `--profile`, whether GitHub lets the profile's account push to each linked repository, and what to do when it refuses ([A peer's GitHub warning](#a-peers-github-warning)), and each one's GitHub event subscription: listening since when, or why it looks instead, offering `gh extension install cli/gh-webhook` when gh lacks its webhook extension |
| `proofkin worktrees --profile worker` | On the worker's machine: what its work keeps on disk (worktrees, build caches, task branches, model session logs), its footprint, its last cleanup with what that couldn't remove and why, and its housekeeping limits; `--clean --dry-run` lists what a cleanup would remove now, and `--clean` runs one ([Housekeeping](housekeeping.md#proofkin-worktrees)) |

## What the messages mean

The progress lines and failures below come from the code as written. `<...>` stands for a
name or number that changes.

| Message | Cause | What to do |
| --- | --- | --- |
| `<peer> stopped before it finished the task` | The peer's agent shut down or restarted in the middle of the task (Ctrl+C, an upgrade, a service restart). Every step running there fails at the same moment with this line. | Nothing at first: it is a machine stop, so the boss resumes the run on its own (see [Did it resume?](#did-it-resume)). |
| `<peer> went offline before it finished the task` | The peer was taken offline (**Availability**) while it ran the task. | Also a machine stop: the boss resumes it. Bring the peer back online, or let a squad step move. |
| `lost the connection to <peer>; waiting up to 900 s for it to come back`, `lost the connection to <peer> again; waiting up to <n> s more for it to come back, 900 s in all` | The step's member dropped while it had the step. The boss waits for it up to 15 minutes (900 s) of awake time, added up over its drops while the step waits: the member coming back ends the wait, but not what it used of the 15 minutes, so a drop less than 15 minutes after it came back waits only for what is left (the second message). A member that stayed connected 15 minutes or longer after coming back gets the whole 15 minutes again for its next drop (the first message). | Wait: once the member is back, the step goes on there, or is sent to it again (next rows). If a member keeps dropping, check its network, and that its machine stays awake ([keeping the machine awake](plans.md#keeping-the-machine-awake)). |
| `<peer> is back and still has it` | The step's member came back from a lost connection and says it still has the step: it runs it, has it queued, or kept its result. | Nothing: the step goes on there, and its card then says what the member says of it. |
| `sent again to <peer>, which came back without it` | The step's member came back from a lost connection without the step: its agent restarted meanwhile, say. The boss sent the step to it again at once, as new work, and the feed says `Plan run <run>: step <step> sent again to <peer>, which came back without it`. A step is sent again this way only once, unless the connection it went on again was lost before the member said anything of it. If the member came back on a newer release, the feed also warns `Plan run <run>: <peer> restarted to upgrade to v<release> before step <step>'s result reached the boss`. | Wait: the step runs there again. |
| `<peer> came back without it and can't take it again: <why>`, `<peer> came back without it a second time` | The step's member came back from a lost connection without the step, and the boss didn't send it again: the member no longer serves the step's provider (`<peer> doesn't serve <provider>`) or no longer shares its folder (`<peer> shares no folder '<folder>' with you`), or the step had already been sent to it again once. The feed warns `Plan run <run>: step <step> not sent again to <peer>, which came back without it: <why>` (or `… a second time`). | Nothing at first: the step moves as when its member stays away; on a squad, it goes to another member at once (`moved here: <peer>: …`). If a member keeps coming back without its steps, find out why its agent restarts ([more](internet-p2p.md#plan-step-reconnect)). |
| `peer disconnected before returning a result`, `peer disconnected before returning a result: its connection dropped <n> times while the step waited, 900 s away in all` | A plan step's member was away 15 minutes (900 s) of awake time in all, over its drops that added up while the step waited (the `lost the connection` row above). The second message comes after two or more such drops. For an ordinary task, its peer was away longer than the 60 s task grace. | Nothing at first: the step moves as when its member stays away, or the boss resumes it as a machine stop ([more](internet-p2p.md#plan-step-reconnect)). |
| `its kept work needs edit access in a folder shared with --worktrees; '<folder>' on <peer> isn't`, `this automatic resume doesn't send it back to <peer>, where it stopped` | The step was moved to `<peer>` (**Move to…**, or by a lead session), which is connected but can't take it. Either the step goes on from the work its last member kept when it stopped, which `<peer>`'s folder can't take (or `<peer>` would refuse the step's model, `model=<model> would be refused for <provider>: <peer> allows only …`, or may not get the work's Microsoft 365 labels), or the run is an automatic resume, which doesn't send a squad step back to the member it stopped on. The step fails, and it isn't a machine stop: the boss doesn't resume it. A peer the step was only tried on before, one that turned it down say, takes it ([more](#moving-a-step-to-another-peer)). | [Resume the run](#resuming-by-hand), the step on a peer that can take it (`--on STEP=@peer:folder`), or once you have fixed what the message names. |
| `waiting for <peer> to reconnect: it holds the branch from step <step>` | A pull request step's turn came while the member that made its branch wasn't connected (it restarted, say): only that member can open the pull request, so the step waits for it as a running step waits for its peer, up to 15 minutes (900 s) of awake time. With `waiting for <peer>, which has the branch from step <step>, to finish its upgrade and come back`, the member installs or restarts onto an upgrade the boss asked for. A resumed run shows it too, its other steps running meanwhile, when no other online member can make that branch (its step has `pin=strict`, say); one the boss resumed by itself waits until the member has been away for 2 hours, or past its usual return if it is usually away then. Below it, `<peer> is offline: it holds this step's branch; start its machine, or Resume later` says what you can do meanwhile. | Start the member's machine, or wait: the step opens its pull request there once the member is back. If it isn't back in time, a run the boss resumed by itself is yours (next row). In any other, the step fails. On a squad, it says how a resume ships it from the work the run kept, on another member (the row after), or `no other online member can make that branch: resume once <peer> is back`, and the boss doesn't resume it by itself. Pinned to the member, it is `<peer> is not connected`, a machine stop the boss resumes ([more](pull-request-branch-holder.md)). |
| `<peer> has been offline for 2 h 5 min (since 01:35): it holds the branch from step <step>; …`, in the feed after `run <id> needs the owner:` | A run the boss resumed by itself waited for the member that holds its pull request step's branch until it had been away for 2 hours, or past its usual return if it is [usually away](usual-absences.md) then. With `<peer> hasn't come back from its upgrade for …`, it was installing an upgrade. The boss doesn't resume the run again. | Start the member's machine, then [resume the run](#resuming-by-hand). If the message ends with ``resume with `<pr-step>: again` ``, another member can ship it meanwhile ([more](pull-request-branch-holder.md#how-long-an-automatic-resume-waits)). |
| ``<peer> holds the branch from step <step> and is offline: resume with `<pr-step>: again` to ship it from the kept work on another member`` | Pull request step `<pr-step>`, on a squad, couldn't open its pull request: only the member that made its branch, in step `<step>`, can, and it wasn't back within the 15 minutes the step waited for it (row above). With `hasn't come back from its upgrade`, it was installing or restarting onto one. With `is no longer on the allowlist`, it was removed from it, and the step failed at once, without waiting. The run kept step `<step>`'s work as a patch (`runs/<id>/<step>.patch`). It isn't a machine stop: the boss doesn't resume it. | [Resume the run](#resuming-by-hand) with the step run again where the plan put it: **Run it again**, the default, in **Resume…**, `proofkin runs resume <id> --profile boss`, or `{"steps": {"<pr-step>": {"how": "again"}}}`. If the member is still away, step `<step>` runs again from the patch on an online member of the squad that can take the pull request step, with edit access in its folder shared with `--worktrees`, on v0.56.14 or later, and with a grant for the Microsoft 365 labels of the work, if it holds any. That member commits the patch as it was, without the model, signs it, and the pull request opens there; meanwhile the pull request step's card says `waiting for step <step> to be made again from its kept work: …`. The model runs only if the patch no longer applies cleanly, to resolve the conflicts. If the member is back, the pull request opens there as before ([more](pull-request-branch-holder.md#shipping-from-the-kept-work)). |
| `<peer> holds the branch from step <step> and is offline, and the run kept no patch of that step's work for another member to ship it from: resume once <peer> is back` | As above, but the run kept no patch of step `<step>`'s work (it was over 4 MB), so only `<peer>` can open the pull request. With `is no longer on the allowlist`, the message ends at `ship it from`. | [Resume the run](#resuming-by-hand) once the member is back: the step waits for it again and opens the pull request there. A member removed from the allowlist must be allowed again first. |
| `<peer> holds the branch from step <step> and is offline, and no member can make it again from the kept work: <why>`, `<peer> holds the branch from step <step> and is offline, and making it again from the kept work on <member> failed: <why>` | The resumed run couldn't make the branch again from the kept work. Either no online member of the squad can take it, `<why>` saying why for each (such as `<member> runs v0.56.13: it would run its model on the kept work (v0.56.14 commits it as it was)`, or `its kept work needs edit access in a folder shared with --worktrees; 'app' on <member> isn't`), or step `<step>` failed on the member that made it again, or was refused there before its task was sent (such as `step '<step>' gets Microsoft 365 content (labels: <labels>) that <member> may not receive: …`, when that member has no grant for the labels of the work). Step `<step>` ends as it did before, its kept work there for another resume. If it stopped for the machine, this is a machine stop too. | Fix what `<why>` says, such as [upgrading](#after-a-deploy-or-upgrade) the members, or granting the labels with the command the message names, then resume the run again. The boss resumes a machine stop by itself ([more](pull-request-branch-holder.md#shipping-from-the-kept-work)). |
| `stopped: <boss> was gone for 60 s` | The requester dropped for longer than the task grace, so the worker stopped an ordinary task. | Reconnect; run the task again. `PROOFKIN_TASK_GRACE_SECS` changes the grace. |
| `stopped: <boss> no longer waits for it` | The requester came back but didn't ask for its running plan step again within two minutes (120 s), or within 30 minutes for a step it named as one its kept runs still wait for after a restart. Its card and result say `task stopped: <boss> no longer waits for it`. | Within 20 minutes of the boss's restart, nothing: the step goes again by itself. Otherwise resume the run ([more](#a-step-stopped-with-no-longer-waits-for-it)). |
| `cancelled by <name>` | Someone cancelled it. | Nothing; cancelled runs are never resumed by the boss. |
| `cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 50 min` | The step's task ran longer than its `timeout=`. Only the time its task ran counts: not the time it waited at its peer before it started (for a free slot, its machine, a folder or its peer), nor paused time, nor the time its pull request was ready while its merge was held, which counts as waited (#2607), nor the time it merged its base branch in or resolved the conflicts that brought, up to as long as its timeout ([merge time and timeouts](merge-time.md)), nor the time its checks ran after its model ([check time and timeouts](check-time.md)). The steps after it are skipped. | The boss doesn't resume it, unless the timeout came while the step merged (its member said so, or an older member's words show it) or while its checks ran (its member's words show it): then it runs it again once with twice the timeout. If it needs more time, resume it with a new timeout: **Timeout** in **Resume…**, or `{"how": "again", "timeout": "2h"}` ([Resuming by hand](#resuming-by-hand)). Or split the step. |
| `the model ran out of time` | The model's run hit its time limit (for Copilot, an hour of awake time) before it finished. Its next attempt goes on from its work. On the step's last attempt, a run that changed files goes on once more from where it stopped, its progress saying `going on past the 1 h limit (once)`, and the step's checks then decide as usual. A second time-out fails the step, and so does a time-out that changed nothing. | If it happens on every attempt, split the step, give it more `attempts=`, or resume it on a faster peer (`--on STEP=@peer:folder`). |
| `the model stopped before it finished` | The model's run ended early (its provider failed or stopped). | As above. If the last attempt stops, the step fails at once, with `the model's run stopped: ...` (a refused model fails the same way), and the boss resumes it as a machine stop. |
| `attempt 1 of 3: the model is working` | The first of the step's model attempts (`attempts=`, at most 5). | Wait. |
| `the machine slept and the model session didn't answer; attempt 1 of 3 goes on in a new session` | The worker's machine slept or hibernated, and the model's session was frozen once it woke. The attempt starts over from the work it left, without using a try. A second freeze in the same attempt uses one: the card then ends with `attempt 2 of 3 starts` ([more](evidence-driven-development.md#model-session-stops-answering)). | Wait. If it happens often, keep the machine awake while it works. |
| `no activity for 25 min: the model session stopped answering; attempt 2 of 3 starts` | The Copilot session of the attempt before sent nothing for 25 minutes of awake time, so it was stopped. This attempt goes on from its work. | Wait. If it happens on every attempt, resume the step on another peer (`--on STEP=@peer:folder`). |
| `attempt 2 of 3: the model is working, told what failed (fmt)` | An earlier attempt's checks failed; this one has their output. | Wait. If the last attempt fails too, read the check output in the evidence run. |
| `attempt 2 of 3: the model is working, going on from where its last run stopped` | The earlier attempt's model run stopped; this one goes on from the work it left. | Wait. |
| `attempt 3 of 3: the model is working, going on past the 1 h limit (once)` | The last attempt's model run reached the provider's time limit after changing files, so it goes on once more from where it stopped. The step's checks then decide as usual; a second time-out fails the step. | Wait. If the step fails, split it or give it more `attempts=`. |
| `attempt 2 of 3: the model is working, told what failed (files it may not change)` | In a `--worktrees` folder, the earlier attempt's work changed files its task may not change, such as a file in `.proofkin/` its step doesn't name; this one is told each and why, to put it back and keep the rest of its work ([more](security-model.md#what-tasks-may-do)). | Wait. If the last attempt leaves one, the step fails with `the model changed files its task may not change` (below). |
| `attempt 1 of 3: running check test (3 of 4); fmt failed, clippy passed` | The worker runs the step's checks (`verify=`), in order, after the model. | Wait. A check waiting for a check slot counts in the peer's `checks_waiting` ([Slow work](#slow-work-and-overload)). |
| `Not done: <why>`, or `Its answer doesn't match expect=<pattern>` | The step's model answered, but its last line was `NOT DONE: <why>`, or the answer didn't match the step's `expect=` (the answer follows; `Its answer is empty` when there was none). The steps after it are skipped, and the boss doesn't try the step again or resume the run by itself ([more](plans.md#step-answers)). | Fix what it says, such as a tool that isn't signed in, then [resume the run](#resuming-by-hand). If the work was done, correct the pattern in the plan and run it again. |
| `the model changed nothing` | The attempt left no change, and a later step builds on this step's work. A model that ran git commit itself, though told not to, still changed what its commits changed: the runtime folds them into the task's one signed commit and its result says so; only commits that end where the step started (a change and its revert) count as nothing. | Make the task clearer, or resume with `--send-back`. |
| `the patch may not change .proofkin/plan-conventions.md: .proofkin/plan-conventions.md is in .proofkin/, whose plan conventions and skills every later step follows: a task may change it only when its step names the file as one it changes` | The step applies earlier work (`apply=`, `base=`) that changes a file in the repository's `.proofkin/` that neither the step's own words nor those of the steps that made that work (along its own chain, #2795) name as one it changes, or that a step named without changing it in the commit the boss recorded, or that several of those steps changed but not every one named (#2899), so nothing is applied and the step fails. A worker from before #2795 checks the work against the step's own words only. Its model's edits there get the same reason, without the `the patch may not change` start (in the agent's terminal as `copilot: denied …` or `claude: denied …`). A path after *Read first*, *Follow* or *see* doesn't count as one it changes ([more](security-model.md#what-tasks-may-do)). | Name the file as a file it changes in the text of the step that makes that change, then run the plan again. |
| `the model changed files its task may not change, so none of its work was committed: .proofkin/skills/x.md is in .proofkin/, whose plan conventions and skills every later step follows: a task may change it only when its step names the file as one it changes` | In a `--worktrees` folder, the task's model changed a file in the repository's `.proofkin/` that the step's own words don't name as one it changes, past its file tools: with a shell command, through Codex, or in a commit of its own. All of a task's work is checked before it is committed: while the task has attempts left, the next one is told each such file and why, to put it back and keep the rest of its work. Once its last attempt leaves one, the step fails, naming each such file (the first 20), and none of its work is committed, not even as unfinished work. A file no task may write (`<path> may contain credentials`, `<path> is tool configuration that could run code; edit it yourself`) or a link (`<path> is a symbolic link or submodule, which a task may not commit`) fails it the same way ([more](security-model.md#what-tasks-may-do)). | If the step should change the file, name it in the step's text as a file it changes, then run the plan again. Otherwise tell the step to leave it alone. |
| ``CI fix (review rounds 0 of 3, CI fixes 1 of 2) · attempt 1 of 2: the model is fixing failed check `test` `` | The two CI fixes and three review rounds are independent. Each head pushed by a review round gets one extra automatic CI fix, even when both budgets are spent. The card counts it separately: `review rounds 3 of 3, CI fixes 2 of 2, and 1 for a review round's head`. | Wait, then [review the fix](#commits-the-boss-adds-to-a-pull-request). |
| ``re-ran `test`: it failed only on a known flake: `ui::opens` (#41)`` | The card says ``re-ran `test` once without using a CI fix: it failed only on a known flake: `ui::opens` (#41)``. The [known flake](pull-request-steps.md#known-flakes) comes from issue #41. | Wait for the re-run. If it fails, the CI fix gets its log and is told to leave that test alone. |
| ``re-ran `test`: it failed only on tests that look unrelated to this pull request's change: `ui::page_loads` (timed out)`` | Every failed test passed on main's latest run and doesn't depend on what the pull request changes, so the step re-runs the failed jobs once before any CI fix ([more](pull-request-steps.md#unrelated-failures)). | Wait for the re-run. If it passes, the card and a pull request comment name the flaky tests, with links to both runs: fix those tests in work of their own ([more](#a-flaky-test-a-card-names)). If it fails again, a CI fix gets the logs of both runs. |
| ``review round (review rounds 1 of 3, CI fixes 0 of 2) · the round reached its time limit after 90 minutes, having changed `src/a.rs`; the next try goes on from its 1 changed file`` | A round's model reached its [limit of 90 minutes](pull-request-steps.md#round-time-limit), or what was left of the step's `timeout=` if that was less. Its edits are kept for the next try ([more](#when-a-round-reaches-its-time-limit)). | Wait. |
| `a person to approve or reject the deployment the run of failed check` … `waits for`, or `a person to look at the run of failed check` … `which didn't complete within its workflow's timeout` | Only [known flakes](pull-request-steps.md#known-flakes) failed, but GitHub re-runs failed jobs only once their workflow run completes, and this one doesn't without a person. | Approve or reject the deployment, or cancel the stuck run, on GitHub. The step then re-runs the failed jobs by itself. |
| ``waiting for the run to finish to read the log of the failed job `windows / test-windows (part 1)` on `abc1234` `` | A job failed while the rest of its workflow run goes on, so GitHub gives no log yet, and its annotations say only "Process completed with exit code 1". Nothing failed in the code that the step knows of: a setup step such as `taiki-e/install-action` may have failed, with "bash startup failure" or "resolved by re-running" in its message, because the runner's bash didn't start ([more](ci-fix-logs.md#when-the-failed-jobs-run-is-still-going)). | Nothing: nobody has to act. Once the run completes, the step re-runs its failed jobs once if they failed for GitHub's reasons, or if the job's first failed step is a [setup action](pull-request-steps.md) without a `name:` of its own, before any build or test step, with no CI fix and no person, and goes on to merge when they pass. If the code failed, it starts a CI fix, or asks a person when none is left. |
| ``re-ran `windows / test-windows (part 1)`: it failed for GitHub's reasons (install-action: installation failed due to bash startup failure…)``, or ``(setup step taiki-e/install-action@v2 failed)``, then a CI fix of the same job | The job's re-run failed too. A failed setup step is GitHub's failure once per head, so a second failure of the job on the same head is the code's: the CI fix gets the re-run's log. | Wait. If the CI fix leaves the head to a person (`waiting for a person to fix CI`, below) and the log still shows the runner's setup step failing, re-run the job on GitHub; **Try another round** has no code to fix. |
| ``waiting for a person to fix CI on `abc1234`: `test` (review rounds 0 of 3, CI fixes 1 of 2)`` | This head's automatic fix failed. | **Try another round** uses the remaining CI fix. Use **Address review comments** for open threads. |
| `waiting for GitHub checks on `abc1234` (Fix CI: `test`)` | The fix was pushed; the boss waits for CI on that commit. | Wait. |
| ``waiting for GitHub checks on `abc1234` (CI fix (review rounds 0 of 3, CI fixes 1 of 2) didn't run: no check fails there now)`` | The CI fix waited for a free slot, and once it had one, no check failed on the head any more: someone ran the failed check again and it passed, or its new attempt still runs. Only the latest attempt of each check run counts. The fix used none of the pull request's rounds ([more](ci-fix-logs.md#the-checks-failing-once-it-has-its-slot)). | Wait. A check that fails later gets a CI fix. |
| ``waiting for GitHub checks on `def5678` (CI fix (review rounds 0 of 3, CI fixes 1 of 2) didn't run: the pull request's head moved from `abc1234` while it waited for a slot)`` | Someone pushed to the branch while the CI fix waited for a free slot. The fix didn't run and used none of the rounds; the step follows the new head. | Wait. |
| ``CI fix (review rounds 0 of 3, CI fixes 1 of 2): CI changed while the round waited for its slot: fixing failed check `ux` `` | The checks failing on the head changed while the CI fix waited for a free slot. It fixes those failing once it has its slot, each with its latest attempt's log. | Wait. |
| ``CI needs a person: `test` `` | The fix failed. If the model changed nothing, the same round first tries to [take the latest base](#each-push-takes-the-latest-base) and push just the merge for CI to try again. Its comment names the base commit. If the head already has it or CI failed on it, there's nothing to push. A sign-in or permission GitHub refused fails the fix at once; a failure of GitHub's connection first waits for GitHub ([more](#when-github-fails-during-a-round)). | Push a fix or use **Try another round**. After the two CI fixes, you can ask for one more per head, regardless of review rounds left. |
| ``waiting for a person: its rounds are used up (review rounds 3 of 3, CI fixes 2 of 2) and `test` failed on `abc1234`; Try another round starts one more CI fix`` | Both budgets are spent and this head has no automatic fix left. | Fix it yourself, or **Try another round** (`POST /api/pr/retry`): it starts one CI fix on that head (`CI fix (review rounds 3 of 3, CI fixes 2 of 2), asked for`). If every try stopped for the machine or GitHub's connection, the head keeps its **Try another round**. |
| ``waiting for a person to push a fix: its rounds are used up (review rounds 3 of 3, CI fixes 2 of 2), and `test` still fails on `abc1234` after the CI fix Try another round started`` | The requested extra fix failed. The card no longer offers **Try another round** for that fix. The worker reads its round comment after a restart so the head doesn't get another extra fix. | Push a fix yourself. Its new head gets its own **Try another round** if its checks fail. |
| `conflict update with main at `abc1234`` | `main` moved on and the pull request conflicts with it. The folder's agent merges `main` into the branch; the progress says `conflict update: merging main at `<commit>` into <branch>`, then `Merging main: resolving conflicts in <files>` while the model resolves them. | Wait, then [check the merge](#check-a-merge-of-main). |
| `conflicts with main at `abc1234` in <files>: they need resolving by hand` | The merge couldn't be resolved. If its checks failed, a fix commit was tried after it; the message then names the files the fix changed outside the conflicts and the failing checks, where to start. | Resolve it yourself, then **Try again**, or `proofkin pr retry <PR> --profile boss`. |
| `merging main at `abc1234` before the push: checking the merge` | `main` moved on before the step opened its pull request, or while a review round, CI fix or update round worked. The folder's agent merges it into what it is about to push and checks the merge with the step's own checks (#2804). The comment then says `Merged main at `abc1234` right before the push.`, or why the push left main out: the merge conflicts and the round couldn't resolve it (the conflict round follows; the step that opens a pull request always leaves it to that round), a check failed with it merged (an update round fixes that), CI failed on main's latest commit, or main couldn't be read or merged ([more](pull-request-steps.md)). | Wait. |
| `review round (review rounds 1 of 3, CI fixes 0 of 2): addressing 2 review comments` | Review threads from a worker or reviewer agent are being addressed. | Wait. |
| `review comments need a person: <why>` | The review round ended on what waiting doesn't mend: GitHub refused its sign-in or a permission, Proofkin couldn't read the review threads, the round declined a person's thread and fixed none (`declined review threads from people are still open`), its model failed or its model's work failed its checks, or the head or threads changed while it worked. Its comment marks its threads as tried, so no later round takes them up by itself. A failure of GitHub's connection first waits for GitHub ([more](#when-github-fails-during-a-round)). | Fix what it names, such as a sign-in (`gh auth login` on the worker) or a declined thread (answer or resolve it on GitHub), then **Address review comments** on the card. |
| `trying again at 14:05 UTC: the last try stopped for the machine: ...` | A CI fix or conflict update stopped because its agent stopped, or one of its checks timed out or ran out of disk space or memory. It is tried again after 10 minutes, then after 30. A CI fix leaves a timed-out whole suite to CI and runs the tests CI's log names instead. If `failing-tests` times out on an idle worker, the next try uses [smaller batches](pull-request-steps.md#ci-fix-timeout). | Wait for the automatic retry. |
| ``review round (review rounds 1 of 3, CI fixes 0 of 2) · attempt 2 of 2: the model is addressing pull request review comments, going on from its last run's 14 changed files (it timed out after 60 minutes)`` | The round's model run reached its 60-minute limit with an attempt left. Its next run goes on in the same folder from what the last one changed, told what changed, which checks it ran and its last notes, rather than starting over (#1677, [more](#when-a-rounds-model-times-out)). | Wait. |
| `trying again at 14:05 UTC: the last try stopped for the machine: the model timed out after 60 minutes; the next try goes on from its 14 changed files` | The round's model run timed out on its last attempt. A review round or CI fix keeps what it changed and hadn't committed for its next try, as a moved round does: that try applies it (`review round (review rounds 1 of 3, CI fixes 0 of 2): applied what its last try changed and hadn't committed when the model timed out after 60 minutes; its model goes on from them`) and its model goes on from there. A run that changed nothing (`…, having changed nothing; the next try starts over`), and a conflict update, start over ([more](#when-a-rounds-model-times-out)). | Wait, or **Try again** now. If a round keeps timing out, split what its review threads ask into a follow-up issue. |
| ``the round reached its time limit after 90 minutes, having changed `src/a.rs`; the next try goes on from its 1 changed file``, `the round neared the end of its step's time limit after 35 minutes, having changed …` | The round's model ran for its limit of 90 minutes in one try, or to just before its step's `timeout=` (#4664). The try ended with its edits kept: a review round or CI fix goes on from them in its next try, and a conflict update starts over ([more](#when-a-round-reaches-its-time-limit)). | Wait, or **Try again** now. If a round keeps reaching the limit, split what its review threads or its failed check ask for into a follow-up issue. |
| `review comments need a person: the work passed its checks, but git push failed: … (tried again with a fresh token)`, ``CI needs a person: `test`. the work passed its checks, but git push failed: …`` | GitHub refused the push of a review round's or CI fix's checked work, and also the same commit pushed once more with the account's token read again (#4604). Only the push failed: the model and the checks were done, so it spends none of the pull request's rounds and marks no thread as tried. The clone keeps the commit, as `refs/proofkin/kept/<commit>`, and a review round keeps its replies ([more](#when-a-push-fails)). | Fix what the refusal names (the row below for a refused token or missing write access). Then **Try another round** on the card (`proofkin pr retry <PR>`) pushes the same commit and posts a review round's replies, without running the model again. If GitHub refused the commit for what is in it (a secret or a workflow file, say), or the branch moved, the pull request got another base, the agent restarted or the clone lost the commit meanwhile, an ordinary round runs the model instead and says why. |
| `git push failed: github.com refused the token (401): …` (or `git fetch failed`, `git clone failed`), `git push failed: remote: Write access to repository not granted…` (403) | The host refused the token of the account Proofkin uses for the repository: with a 401 the token is invalid, expired or revoked; with a 403, which keeps the host's own words, the account can't write to the repository. Proofkin's own git calls send only that token: they use none of the machine's credential helpers, such as Git Credential Manager, and never prompt. | Run `proofkin doctor --profile <profile>` on that machine: its `github` lines say what GitHub refused and what to do. For a 401, `gh auth status` checks the sign-in and `gh auth login` signs in again. If a round's push failed, then press **Try another round** (the row above). |
| `a call to GitHub failed (TLS handshake timeout); trying again in 5 s` | A review round's or CI fix's call to GitHub failed for a moment: a TLS handshake or other timeout, a connection reset or refused, a host name that didn't resolve, HTTP 502, 503 or 504, or a secondary rate limit. It is made again up to three more times, after 5, 15 and 40 seconds; a reply or comment only when GitHub surely didn't get it. Sign-in and permission errors aren't ([more](#when-github-fails-during-a-round)). | Wait. If it keeps failing, check the machine's network and [GitHub's status](https://www.githubstatus.com). |
| `waiting for GitHub: trying again at 14:05 UTC: the last try's call to GitHub kept failing: ...` | The call above, or a push, still failed after its own tries. The review round or CI fix waits as after a machine stop: it is tried again after 10 minutes, then after 30. It keeps its model's work once that passed its checks, and comments only when it ends, so its review threads aren't marked as tried meanwhile. | Wait. If it keeps failing, check the machine's network and [GitHub's status](https://www.githubstatus.com). |
| `gh's answer couldn't be read: ...; the boss checks it again` | The GitHub CLI's answer to one of the boss's merge checks wasn't JSON: it was cut off, or gh itself failed reading JSON. The checks asked again after 5, 15 and 40 seconds, and every answer was unreadable. The pull request keeps its place in the merge queue, and the boss checks it again; it doesn't leave the merge to you for this (#3351). | Wait. If it keeps happening, check that `gh` works on the boss's machine (`gh api user`). |
| `review round (review rounds 1 of 3, CI fixes 0 of 2): going on with its last try's checked work, without running the model again`, ``CI fix (review rounds 0 of 3, CI fixes 1 of 2): going on with its last try's checked fix of failed check `test`, without running the model again`` | An earlier try's call to GitHub kept failing after the model's work passed its checks. This try pushes that work unless GitHub has it, then replies to and resolves the review threads it hasn't. A head that moved before the round pushed or replied drops that work: the model works again on the new head. Once a review round pushed or replied, it goes on only while the head still has what it pushed or replied about ([more](#when-github-fails-during-a-round)). | Wait. |
| `review comments need a person: GitHub's connection kept failing (TLS handshake timeout): ...`, ``CI needs a person: `test`: GitHub's connection kept failing (TLS handshake timeout)`` | GitHub failed the round's last try too, and the round has no tries left. Unless it pushed its fix or replied to a thread first, it doesn't count as one of the pull request's rounds, and doesn't mark its review threads as tried. | Once GitHub answers again, use **Address review comments** for open threads or **Try another round** for CI. |
| `git push failed: remote: Duplicate header: "Authorization"` (HTTP 400), on a release before this one | A machine's git credential helper (Git for Windows sets `manager`, Git Credential Manager) added its own stored credentials as a second Authorization header after GitHub refused the agent's token. The agent's own git calls no longer use credential helpers or prompts, so the error names the refused token instead (`refused the token (401)`, in a row above). | Do as for a refused token. Upgrade the worker if it still says this. |
| `waiting for GitHub checks to start`, `waiting for GitHub checks to finish`, `waiting for GitHub to report mergeability` | The boss watches the pull request and waits for GitHub. | Wait. If CI never starts, check the repository's workflows. |
| `CI didn't start on abc1234: the ci workflow's run ended in startup_failure (<url>)` | GitHub didn't start the head's CI, often during a GitHub Actions incident. The step pushes an empty commit to start it again once GitHub reports Actions operational, twice at most ([more](ci-start.md)). | Wait, or **Run CI again** now. |
| `pull request #12 is open: waiting for it to be merged (<url>)`, `waiting for it to be merged` | The pull request is open, green or waiting for its CI, and nothing needs a person. | Merge it, or turn on automatic merges. |
| `2 review threads need you` | Open review threads from people. | Answer them on GitHub. |
| `ready for you to merge` | Green, and automatic merges are off, its step says `merge=owner`, or its project or repository [keeps merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner). | Merge it. To let the boss merge, `proofkin plans merge auto --profile boss`, and `--merge default` for the project or the repository. |
| ``ready to merge once sign-off `ok` is approved`` | Green, and the boss merges it once that sign-off is approved, whether the folder's agent follows the pull request or the boss watches it without its peer (#1517). A sign-off that runs after the pull request step, directly or through other steps, doesn't hold its merge (#1510). | Answer the sign-off (`/approvals`). |
| ``no check run from `windows.yml` (label `windows`) appeared on `abc1234` in 5 minutes: the boss merges without it`` | The step labeled its pull request (`labels=`, or its repository's `pr_labels:`), and the label starts a workflow, but no check run from it appeared on the ready head in the 5 minutes the boss waits for one. A check run GitHub skipped, as for another label, doesn't count. The boss merges once the head's other checks passed (#1646, [the checks a label starts](pull-request-steps.md#labeled-checks)). | If the workflow should have run, look for its run in Actions, and check that the default branch's copy runs on `pull_request` events of type `labeled` for that label. Then run it on the merged commit, by hand if it doesn't run on main by itself. |
| ``re-ran `windows / test-windows`, cancelled on `abc1234`: waiting for it``, `` `windows / test-windows` was cancelled on `abc1234` and no other run replaced it: re-running it once its workflow run finishes `` | A check run on the head was cancelled, and no other run of its job replaced it, so the step re-runs its GitHub Actions job, once per head and job on its own (#1717). GitHub re-runs no job of a workflow run that hasn't finished: the step re-runs it once the run has. Its comment on the pull request saves the re-run, so a restart doesn't re-run it again ([more](cancelled-checks.md#the-step-re-runs-its-job-once)). | Wait. The head isn't merged until a run of the job passed. |
| `` `windows / test-windows` was cancelled on `abc1234` and no other run replaced it: re-run it, or press Try another round ``, ``…: GitHub refused to re-run it (<why>); re-run it, or press Try another round`` | The step's re-run was cancelled too, or GitHub refused to re-run the job though its workflow run finished. The step re-runs nothing more on its own, and the boss doesn't merge the head ([more](cancelled-checks.md#when-a-person-is-needed)). | **Try another round** on the card (`POST /api/pr/retry`) re-runs the job once; if GitHub refused, first fix what it said. Or re-run the job on GitHub. |
| `` `build` was cancelled on `abc1234` and no other run replaced it: re-run it; the step re-runs only GitHub Actions jobs `` | A check run of another app than GitHub Actions was cancelled, or one of GitHub Actions that isn't a job of the repository's workflows, as one an action made. The step can't re-run it, so its card offers no Retry. | Re-run it where it runs. |
| ``the boss left the merge to you: `test-windows` was cancelled on `abc1234` and no other run replaced it`` | A run of a check the merge waits for was cancelled after the step called the head ready, and no other run of its job replaced it. | Once a run of the job passed, **Try the merge again** on the card. |
| `the boss left the merge to you: it changes .proofkin/, a change the boss never merges on its own (.proofkin/plan-conventions.md)` | The pull request changes the repository's `.proofkin/`, its skills or plan conventions. The boss never merges such a change on its own, even with automatic merges on (#2300, [more](plans.md#what-the-boss-does-by-itself)). | Read the diff of the protected files on the card, then **Merge as owner…** to approve that change; the pull request then goes through the merge queue ([the merge queue table](#why-is-my-pull-request-waiting-in-the-merge-queue) has the details, #3040). Or merge it yourself. **Try the merge again** doesn't have the boss merge it: it reads the files again and still leaves it to you. |
| `the boss left the merge to you: GitHub lists only the first 3,000 files a pull request changes, so it couldn't check whether the pull request changes .proofkin/` | The boss couldn't read every file the ready head changes, so it can't tell whether the pull request leaves `.proofkin/` alone. | Check its files, then merge it yourself. **Try the merge again** on the card has the boss read them again, which helps only when a read failed for a moment. |
| `waiting for a free slot on worker (1 task ahead)` | The worker runs 2 tasks at a time; this one is queued (`next in line`, `1 task ahead`, `N tasks ahead`). | Wait, or [move the step](#moving-a-step-to-another-peer) to a less busy peer. See [Slow work](#slow-work-and-overload). |
| `waiting for a free slot on this machine: 3 of 3 in use (next in line)` | The machine's task budget (`PROOFKIN_MACHINE_TASKS` or `--machine-tasks`) caps the tasks its agents run at once, all together, and they run that many; this one is queued and starts when a task ends on any of them. A squad step moves as soon as a member on another machine can start it now, never to another agent on this machine (the same machine ID), whatever that agent last reported; while none can, it waits here (#2266). | Wait, or raise the machine's budget (`proofkin agent limits --machine-tasks`), or add a member on another machine to the squad. |
| `CI fix (review rounds 0 of 3, CI fixes 2 of 2): waiting for a free slot on this machine: 1 of 1 in use (next in line); its CI-fix round waits on office: no other member of #devboxes can start it now: office2 is on office's machine, which has no free slot (1 of 1 in use)` | The pull request step's round waits for its machine's task budget (`--machine-tasks`), which other work fills. No other member of the squad can start the round now: the boss never moves it to another agent on that machine (the same machine ID), whatever that agent last reported, so it sends no task and stops none while the round waits. The round starts on office once a slot there frees up (#2266). | Wait, or raise the machine's budget (`proofkin agent limits --machine-tasks`), or add a member on another machine to the squad. |
| `…; it moved off w1 1 minute ago and doesn't go back within 5 minutes` | The boss moved the round off w1 less than 5 minutes ago because w1 couldn't start it. The round doesn't go back to w1 within those 5 minutes, so it doesn't go back and forth: it goes to another member that can start it now, or waits where it is for a free slot. It goes back sooner only when w1 is the only member besides the round's peer that isn't paused and can take its pull request over (#2266). | Wait. |
| `…; w2's machine has no free slot (1 of 1 in use)` | w2's machine runs as many tasks as its budget allows, as w2's own report, or that of another member of the squad on its machine (the same machine ID), last said: one agent's report of their machine can lag behind another's, so w2 may still show a free slot. The boss moves no step or round to any agent on that machine while a member there reports it full (#2266). | Wait. |
| `on devbox: office skipped: its machine has no free slot (1 of 1 in use)` | office's machine runs as many tasks as its budget allows, so squad placement skipped it, and every other member on that machine, for a member on another machine (#2266). When every member's machine is at its budget, it skips none for this, and the step waits for a free slot where it goes. | Nothing. |
| `on devbox2: belton-devbox-ai skipped: a personal machine; work repositories stay on managed machines`; also `…skipped: a machine not known to be managed; …`, and `…; Microsoft 365 content stays on managed machines` | The step is a squad (or `#any`) step in a [work repository's](work-repositories.md#what-makes-a-repository-a-work-repository) folder (on a GitHub Enterprise host such as GHE.com, on Azure Repos, or reached with an account you marked as work), it is given the results of a step in such a folder, or it carries Microsoft 365 content, and belton-devbox-ai's last hello told its machine isn't company-managed: it is personal, or it told nothing (a Linux machine, a release from before this rule, or an owner who never said). Squad placement skipped it for a member on a managed machine. A pull request step's card says `belton-devbox-ai skipped: …` too of a peer it didn't ask to review or approve a work repository's pull request. Steps in a personal repository's folder still go to it (#2311). | Nothing, if its machine is personal: it keeps personal and open-source work. If its machine is company-managed, run `proofkin agent device managed --profile <its profile>` on it and start its agent again; a release from before this rule needs an upgrade (`proofkin peers upgrade belton-devbox-ai --profile boss`). Its card under **Peers** › **Details** says what the boss knows. |
| `waiting for a member of #devs on a managed machine: belton-devbox-ai skipped: a personal machine; work repositories stay on managed machines` | Every online member of #devs that could take the step is on a machine that isn't company-managed, so the step waits at the boss, as when every member is paused, rather than go to one (#2311). A task you send to #devs by hand (in a work repository's folder, with `mcp=workiq`, or with an attachment that holds Microsoft 365 content) is refused with these words instead, before anything is sent. | Wait for a member on a managed machine to come online, add one to the squad, or say that a member's machine is managed (the row above). The step goes on by itself; send a refused task again. |
| `belton-devbox-ai is a personal machine; work repositories stay on managed machines`, or `belton-devbox-ai is a machine not known to be managed; Microsoft 365 content stays on managed machines` | The step is pinned to `@belton-devbox-ai`, and when its turn came the boss's last hello from it said its machine isn't company-managed, while the step's folder is a work repository's, the step is given the results of a step in such a folder, or it carries Microsoft 365 content. A sign-off that shows Microsoft 365 content, or such results, to such a peer approver fails the same way. A pinned step fails rather than waits. The plan check refuses it before the plan starts ([Plan check messages](#plan-check-messages)), so this is a member that changed what it tells after the check, or a plan started without it (#2311). | [Resume the run](#resuming-by-hand) with the step on a member on a managed machine (`--on STEP=@peer:folder`). If belton-devbox-ai's machine is company-managed, run `proofkin agent device managed --profile <its profile>` there, start its agent again, and resume the run. |
| `belton-devbox-ai is a personal machine, and folder 'app' there is a work repository (it is on GitHub Enterprise, contoso.ghe.com): work repositories stay on managed machines. Send it to a member on a managed machine.`; on a machine not known to be managed it ends ``…, or, if belton-devbox-ai's machine is company-managed, run `proofkin agent device managed` there and start its agent again.`` | A task you sent by hand to belton-devbox-ai in a [work repository's](work-repositories.md#what-makes-a-repository-a-work-repository) folder (from the web UI, another agent over MCP or A2A, or `/delegate @belton-devbox-ai`), and its machine isn't company-managed, as its last hello told. Nothing was sent. A task sent to the first peer that serves goes only to a member on a managed machine, and says this when none is (#2311). | Send it to a member on a managed machine, or to a squad, whose placement skips such members. If its machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again. |
| `folder 'app' on belton-devbox-ai holds contoso.ghe.com/acme/app, a work repository (it is on GitHub Enterprise, contoso.ghe.com), and belton-devbox-ai is a personal machine: work repositories stay on managed machines` | The member refused a task in its folder itself, before its model ran: the folder holds a work repository's clone, by its host or its owner's work accounts, and its machine isn't company-managed, as it tells its bosses. Its folder is a clone made before this rule, or one shared by hand; a boss on this release doesn't send such a task (#2311). | Run the task on a member on a managed machine. If belton-devbox-ai's machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again. |
| `contoso.ghe.com/acme/app is a work repository (it is on GitHub Enterprise, contoso.ghe.com), and this is a personal machine: work repositories stay on managed machines.`; on a machine not known to be managed it says `…, and this is a machine not known to be managed: …` and ends `If it is company-managed, say so: proofkin agent device managed --profile alice` | `proofkin repo link`, `proofkin start`, `proofkin join`, `proofkin repo create` or a new repository, or Connect a repository (on this machine, or asked of this member's agent by its owner's) tried to clone a work repository on a machine that isn't company-managed, by what its owner set or its agent found out. Nothing was cloned or shared. Connect's stages after the clone say it after `the stages after the clone read <repository> from a copy on this machine, as only your peers have it:` when only your peers have it, as they would read your own copy. The reason in the parentheses is `it is on Azure Repos`, `it is on GitHub Enterprise, <host>`, `its account <login>@<host> is a work account`, `its token names no account, and <login>@<host> on its host is a work account` (connected with a token on a host where you marked an account as work), `the agent that asks for it says so` (the asking agent, or the boss whose invite `proofkin join` redeems, has the account marked as work; this one doesn't) or `its accounts can't be read: <why>` (every repository counts as a work one then). | On a personal machine, don't clone it there: work on it from a member on a managed machine. If the machine is company-managed, run the command the message names, then try again. If the repository isn't a work one because its account is marked as work by mistake, unmark it (`proofkin github work <login> --off --profile alice`); one connected with a token, connect with its gh auth account instead. For `its accounts can't be read`, fix or restore the profile file the reason names, then try again. |
| `dev.azure.com/acme/app/app is a work repository (it is on Azure Repos): only managed machines get it`, then a line for each member left out: `builder: a personal machine, so it isn't cloned there: work repositories stay on managed machines`, or ``laptop: a machine not known to be managed, so it isn't cloned there: work repositories stay on managed machines; if it is company-managed, run `proofkin agent device managed` there and start its agent again (upgrading an older release), then Connect again`` | Connect a repository (`proofkin repo connect <url> --squad S`, or the web UI's) left the member out of a work repository's clone stage: its machine is personal, or not known to be managed. The members on managed machines go on, and the ones left out aren't asked. When none is left, the clone stage fails with these lines, so you can try it again. For your own digital worker on this machine, the line says ``run `proofkin agent device managed --profile <you>`, then Connect again``. | Nothing for a personal machine: the repository goes only to managed members. For a company-managed one, run the command on that machine, start its agent again (or upgrade an older release), then Connect again: the members that have the folder keep it. |
| `devbox2 is a personal machine, and contoso.ghe.com/acme/new would be a work repository (it is on GitHub Enterprise, contoso.ghe.com): work repositories stay on managed machines` | A new repository ([New repository on a worker](lifecycle.md#new-repository-starting-an-app), or From an idea's) would be a work repository, as it is made on a GitHub Enterprise host or with an account you marked as work, and the peer asked to link it is on a machine that isn't company-managed. Nothing is made. For a squad, the member is left out and named instead. | Link it on a worker on a managed machine. If devbox2's machine is company-managed, run `proofkin agent device managed` there, start its agent again and try again. |
| `document Plan.docx holds Microsoft 365 content, and devbox2, which would run this, is a personal machine: Microsoft 365 content stays on managed machines. Send the message without it, or to a peer on a managed machine` (also a `knowledge topic` or a `linked page`) | A message or step attaches Microsoft 365 content, and the peer that would run it is on a machine that isn't company-managed, even though its grant covers the content's labels (#2311). The message is refused before anything of it is sent. A message sent to a squad skips such members instead, its card saying so, and goes to a member on a managed machine. | Send it without that attachment, or to a peer on a managed machine by name or to a squad with one. If devbox2's machine is company-managed, run `proofkin agent device managed` there and start its agent again. |
| ``belton-devbox is not connected; waking belton-devbox's Dev Box `beltoalb` (starting…)``; also `(checking it…)`, and ``lost the connection to belton-devbox; waking …; its 900 s wait for it to come back starts once it runs`` | The member is away and its owner turned on [waking its Dev Box](internet-p2p.md#waking-a-members-dev-box) (`proofkin peers devbox-wake belton-devbox on`). The boss read its Dev Box and started it with your Azure sign-in, and follows the start. A step the member was running doesn't count the time toward its reconnect grace until the Dev Box runs. | Nothing: the card goes on to *belton-devbox's Dev Box `beltoalb` is running*, the member's agent connects and the step goes on there. |
| ``couldn't wake belton-devbox's Dev Box `beltoalb`: its start failed: …``; also `it was started 4 minutes ago, and Proofkin starts a Dev Box at most once every 15 minutes: not again for 11 min`, `it wasn't running 30 minutes after it was asked to start`, and the reasons that the Azure sign-in, Node.js 18 or later or the Dev Box isn't there | The boss couldn't make the member's Dev Box run. It starts a Dev Box at most once every 15 minutes, counted per Dev Box, and never stops or hibernates one, so a failed start isn't tried again before then. The time a step the member was running waited counts toward its reconnect grace after all. | Read the reason. Sign in to Azure on the boss's machine (`az login`), install Node.js 18 or later there, check that the sign-in has the Dev Box User role on the project, or start the Dev Box by hand. `proofkin doctor` checks the server's install and the sign-in. |
| `MCP server 'workiq' in 'app' is Work IQ, and devbox2 is a personal machine: Microsoft 365 content stays on managed machines`; on a machine not known to be managed it says `… is a machine not known to be managed: …` and ends ``; if it is company-managed, run `proofkin agent device managed` there and start its agent again`` | A task or step asked for the Work IQ server of a member's folder (`mcp=workiq`), and that member's machine isn't company-managed as its hello tells, so its agent refused it before its model ran: a member serves its Work IQ to no peer's task there, whatever their grant (`--m365-tools`) (#2311). A plan places such steps only on managed members; this comes from a task sent to the member by name, or from a boss on an older release. | Send it to a member on a managed machine, or without `mcp=workiq`. If devbox2's machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again. |
| **Not known to be company-managed: its agent couldn't tell, or its release doesn't say** (a peer's card, under **Details**) | The member's last hello told nothing of its machine: its agent can't find it out (Linux, or the command failed) and its owner never said, or it runs a release from before this rule. Work repositories and Microsoft 365 content stay off it. | If its machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again, or upgrade it. Otherwise nothing: it keeps personal work. |
| `could not tell whether this machine is company-managed, so its bosses hear it is unknown (set it with proofkin agent device): dsregcmd /status didn't answer within 10 s`; also `…so a work repository isn't cloned here…` (from a command that clones), and `could not read what this machine's owner set of it, so its bosses hear it is unknown: <why>` | The agent, or the command that clones, couldn't find out what the machine is: `dsregcmd /status` (Windows) or `profiles status -type enrollment` (macOS) failed or didn't answer within 10 seconds, or what its owner set can't be read. The machine counts as unknown, so it gets no work repository or Microsoft 365 content. The agent says so as it starts, on its standard error: in its terminal, or in `service.log` or `agent.log` in the profile's folder. | Say what the machine is: `proofkin agent device managed\|personal --profile <profile>`. What you set is used, and the machine isn't asked. If what its owner set can't be read (a digital worker whose owner's profile won't load), fix that profile first. |
| `waiting for folder app: another task works there (next in line)` | The folder allows fewer editing tasks at once (`share tasks app 1`) and one is running. | Wait, or raise the folder's limit. |
| `the review found missing what the workers can't produce where they run: <item> (why: <why>). Sending it back would only repeat the same round.` | A delegated sign-off's review found missing what the steps report they couldn't produce for lack of an OS, a tool or an access no worker has (say, Linux runs on an all-Windows squad). The boss didn't send the work back: the sign-off waits for you, and the audit log records it as `left for the owner`. If the review also found work missing that the workers could redo, the message ends with `It also found this work missing: <item>.` | Answer the sign-off (`/approvals`): approve it, or ask for changes the workers can make. To get the evidence, run that part where it can run, such as on a peer with that OS. |
| `it was sent back once for this, and the same thing is still missing: <item>. Sending it back again would only repeat the same round.` | The boss's delegated review already sent this step's work back for the same missing item, and the work done again still misses it. The items it sent back for are kept with the run, so a restart of the boss doesn't forget them. | Answer the sign-off (`/approvals`): decide whether the work can do without it, or ask for changes yourself. |
| `waits for your approval to share topic <name> (<scope>, <n> characters, SHA-256 <hash>…) with <peer>, outside its sharing scope` | The step would take a topic or skill of yours to a peer its [sharing scope](knowledge-sharing.md) doesn't take, so nothing of it is sent until you answer. | Answer it under **Waiting for your approval** (or `/approvals`): share it once, widen its scope for good, or refuse ([more](knowledge-sharing.md#4-approval-beyond-the-scope)). |
| `not sent to <peer>, outside their sharing scope: topic <name> (<scope>, <n> characters, SHA-256 <hash>…)` | The step ran without a topic or skill of yours: a private one, which never goes, one you refused (the line ends with `(refused: <name> by you)`), or one a sign-off's peer approver may not see. | Nothing, if that's what you meant. Otherwise give it a scope that takes the peer, and run the plan again. |
| `you refused to share topic <name> (…) with <peer>, and stopped the step` | You answered **Refuse and stop step**. The steps that need it don't run. | Resume the run once you've decided what the step may have. |
| `attempt 1 of 2: the model is working; moves to @w2 once attempt 1 of 2 ends (moved by you)` | Someone moved the running step with **Move when this attempt ends** (**Move when this round ends** for a pull request step, whose card names its round: `once review round (review rounds 1 of 3, CI fixes 0 of 2) ends`). It keeps running on its peer until then and moves as its next attempt begins, or once the pull request step waits again. It doesn't move if that attempt or round finishes the step. | Wait, or **Move to…** again and **Move now** to move it at once ([more](#moving-a-step-to-another-peer)). |
| `review round (review rounds 1 of 3, CI fixes 0 of 2): applied what w1's round changed and hadn't committed before the step moved here; its checks run on them again`, or `…; its model goes on from them` | The pull request step moved here from w1 during a review round or CI fix (`CI fix (review rounds 0 of 3, CI fixes 1 of 2): applied …`). w1 handed on what the round changed and hadn't committed, and this peer applied it in the same round, on the same head. The round's checks run on it again, without the model when w1's model had finished (`review round (review rounds 1 of 3, CI fixes 0 of 2) · attempt 1 of 2: checking the work w1 handed on, without running the model again`); else the model goes on from it. | Wait. |
| `review round (review rounds 1 of 3, CI fixes 0 of 2): couldn't apply what w1's round changed and hadn't committed (<why>), so the round starts over` | What w1 handed on doesn't apply here. | Wait: the round runs from the start, its model too. |
| `timed out after 1800s` (a check's output) | The check ran for 30 minutes. A squad avoids a member whose last run of that check timed out. | See [A worker that can't build](#a-worker-that-cant-build). |
| `held: release v<version> is merging its version bump (#<n>)` (a ready pull request's card) | An automatic release's bump is about to merge, so the boss merges no other pull request of that repository but the fix of an issue the release may wait for ([more](releases.md#when-the-bumps-checks-fail)). | Nothing: it goes on once the bump merged, or while the release is paused or in **Needs you**. To let it go first, run `proofkin release pause --repo <folder> --profile <name>`, then `release resume`. |
| `Fix main first: leaving P0 issue <repo>#<n> (<title>) to <agent>, which took it first` (the feed) | Another of your agents took the `P0` issue: its take comment's hidden marker names it, and it acted on the issue within the last hour. This agent re-runs, comments and drafts nothing for it, and holds no merge until that agent finds the issue real ([more](fix-main-first.md#one-agent-per-issue)). | Nothing: that agent triages the issue and starts its plan. If it stops, this agent takes the issue over once it hasn't acted on it for an hour. |
| `Fix main first: P0 issue <repo>#<n> (<title>), which <agent> acts on, is a real break of main, so this agent merges no other pull request of <repo> until it closes` (the feed) | The agent this one left the issue to found it real: its **Real** comment, or its take comment's refreshed marker, says so. This agent holds the repository's merges as that one does, but the fix's ([more](fix-main-first.md#the-merge-hold)). | Nothing: the held pull requests go on once the issue closes. To let one merge sooner, use **Merge anyway…** on its card. |
| `Fix main first: <agent> took P0 issue <repo>#<n> (<title>) over, so this agent no longer acts on it` (the feed) | This agent didn't act on the issue for an hour (it was stopped, or Fix main first was off), so another of your agents took it over. Ending with `; plan <n>, which it started for the issue, goes on until you stop it`, this agent had started a plan for it. | Nothing, or stop that plan if the other agent's plan does the same work. |
| A worker doesn't take a `P0` issue (no *Fix main first: took P0 issue* in its feed) | Fix main first is off by default on an agent that runs no plans for you: no squads, no workers it delegates to and no plan runs of its own. The peers on a worker's allowlist that may not delegate to it don't count, nor do the plans Fix main first started there. The boss takes the issue. | Nothing, if the boss runs. To have that agent take `P0` issues, run `proofkin plans fix-main-first on --profile <name>` there ([more](fix-main-first.md#the-setting)). |
| `Fix main first: run <id> of <repo> is being re-run already, by another agent or a person, so the boss waits for that attempt's result…` (the feed) | The failed run of a `P0` issue was re-run by someone else before the boss re-ran it, or just as it did, and GitHub refused the boss's re-run as already running (HTTP 403). That re-run answers the triage, as the boss's own would ([more](fix-main-first.md#the-triage)). | Nothing: once that attempt ends, the boss finds the issue flaky (it passed) or real (it failed). |
| Several *Proofkin's boss took this issue (Fix main first)* comments on one `P0` issue | One agent acts on each issue: each take comment ends with a hidden marker (`<!-- proofkin-fix-main-taken-by: … -->`) naming the agent that posted it, and the others leave an issue to the agent its marker names. A *took this issue over … from agent `…`* comment is a second take by design: the agent it names hadn't acted on the issue for an hour. Two agents that take it at the same moment each read the comments again, and the later one deletes its own, so a second comment may show for a moment. When GitHub listed the first take late, the later agent finds it when it next reads the comments, right before it re-runs, comments a verdict or starts a plan, or when it refreshes its marker, and deletes its own then. One that stays comes from an agent that doesn't read the marker, such as one on an older release ([more](fix-main-first.md#one-agent-per-issue)). | Nothing for a take-over or a comment that goes away. Otherwise upgrade the agent that posted the extra one, or run `proofkin plans fix-main-first off --profile <name>` on it, and stop its duplicate plan. |
| A worker takes `P0` issues (*Fix main first: took P0 issue* in its feed) | Fix main first is off by default for a worker, so someone turned it on there with `proofkin plans fix-main-first on` or in **Settings › GitHub and the tracker › Fix main first**; or the agent runs plans for you (it has squads, peers on its allowlist that it doesn't let delegate to it while no peer may delegate to it, or plan runs of its own that Fix main first didn't start), which makes it a boss for this setting; or it runs an older release, on which Fix main first is on by default for every agent. `proofkin plans fix-main-first --profile <name>` on that agent says whether it is on there and why ([more](fix-main-first.md#the-setting)). | To leave the issues to the boss, run `proofkin plans fix-main-first off --profile <name>` on that agent. That sets the choice, whatever the default and the release. |
| `Real` posted for a run that was flaky, with a comment *GitHub didn't re-run the failed jobs of run <id> (…), so the boss takes it as a real break* | GitHub refused the boss's re-run for good, with an HTTP 4xx other than a rate limit (a permission, a run too old to re-run, a missing scope of the profile's GitHub account), which the boss reads as a break. A 403 *This workflow is already running* is not read so, nor is a newer attempt someone else started: both are judged from that attempt's result. Nor is a server error, a rate limit, a timeout or a failed connection: the boss tries again at its next look, which finds the attempt if GitHub started it ([more](fix-main-first.md#the-triage)). An agent on an older release reads that 403, and those failures, as a real break. | Read the reason in the comment. If the run passed on a later attempt, close the issue or label it `flaky` yourself, and give the profile's GitHub account the permission it lacked; upgrade the agent that posted it if the reason was *already running*. |

## Did it resume?

### When the boss resumes on its own

While the boss runs, it resumes a run whose failed steps all stopped for the machine: a
peer stopped or went offline, a model run or check stopped (such as a timeout or an
out-of-memory error), or GitHub refused a pull request push after its retries, or its own
`timeout=` cancelled it (#2961). A step its timeout cancelled runs again with twice the
timeout it ran with, at most 7 days (`timeout=1h` runs again with `timeout=2h`, then `4h`).

- It waits **5 minutes** before the first resume and **20 minutes** before the second.
  After two, it tells the owner if the run stops again.
- A **squad** step goes to another able member, not the one that stopped, using the least
  loaded machine first.
- A step for a **named peer** waits up to an hour from the stop for that peer to connect
  again; if it doesn't, the feed says `run <id> needs the owner: could not resume
  automatically: <peer> did not connect again within an hour`. A pull request step pinned to
  the peer that holds its branch doesn't hold the resume back: the new run waits for that peer
  until it has been away for 2 hours, or past its usual return if it is usually away then
  ([more](pull-request-branch-holder.md#how-long-an-automatic-resume-waits)).
- A **pull request step** waits for its peer to follow the pull request again (`waiting for
  <peer> to follow the pull request`). After an hour it moves to another connected peer
  whose folder is linked to the same repository and takes pull request steps, or the boss
  watches it for merging. The feed names who took over and why.

It never resumes on its own:

- checks that ran and failed;
- rejected sign-offs;
- cancelled runs;
- work a model says it can't do: its answer's last line is `NOT DONE: <why>`, or the answer
  doesn't match the step's `expect=` ([a step that fails on its answer](plans.md#step-answers)).
  The step's card says **Failed**, with the model's reason (`Not done: <why>`, or `Its answer
  doesn't match expect=<pattern>` and the answer, secrets redacted); the steps after it are
  skipped. A scheduled run fails the same way: the schedule's card says **Failed** and
  `last_status` is `failed` in `GET /api/schedules`, so the next run still starts on time.
  Read the reason, fix what it names (a tool that isn't signed in, a folder the model
  couldn't read, a step's words that left out what it needed), then use **Resume…** or let the
  schedule's next run try again. If the work was done and the answer only worded it
  differently, change the step's `expect=` instead. For a scheduled plan, see also
  [a schedule that says "done · nothing proven"](#a-schedule-that-says-done--nothing-proven);
- a plan with `resume: off` in its text;
- any run while automatic resumes are off (`proofkin plans auto-resume off --profile boss`,
  or the **Plans** card).

### How to tell

- The feed says `resumed run <id> automatically: <step> stopped on <peer>: <why>; try 1 of
  2` for an automatic resume, and `Resuming run <id> (plan 7) in plan 9: 2 steps reused, 1
  to run` for one you started (plan 7 is the stopped run's plan ID, plan 9 the new one's).
- After two tries: `run <id> needs the owner: <why>; 2 automatic resumes already tried`.
- On a tracked run's issue, the 🔁 comment says `Plan 9 (run <new id>) of **boss** resumes
  plan 7 (run <id>)` and links the new run's plan record, whose *Resumes* section says the
  same.
- The old run's card says **Resumed in run** with a link, and how the new run went (for
  example `pull request #12 merged`). The new run says **Resumed by run** on the old one's
  evidence run and links back.
- A plan that builds on the run's work (`base=RUN:STEP`, or **Build on it…**) is not a resume:
  the old run's card says **Continued in plan N** with the plan's status and a link, and plan
  N's card says which run it builds on. While it runs, **Resume…** and **Try again** on the
  old run warn first (`plan 2091 already builds on this run's work`), because either would
  start another copy of the work.
- In the API, `resumed_by` in a run's summary (`GET /api/runs`, or `summary` in
  `GET /api/runs/{id}`) lists the runs that resume it. The new run's `run.json` names the
  run it resumes in `resumes`, and an automatic one has `automatic_resume` (`try_number`,
  `message`, and `escalated` for the fan-ins that ran out of time and the model each runs on
  now, #3830).
- A resume that is scheduled but hasn't started is kept as `auto-resume.pending` in the
  run's folder. Nothing else shows it until it starts.
- While the run still goes on, each of its failed steps says what comes next (`retry` on the
  step's task in `GET /api/state`, #2961): `automatic` when the boss will resume it by these
  rules once the steps in `waits_for` end (with `automatic_n` of `automatic_of`, the try),
  `queued` when you queued its resume, or `offer` when it waits for you. A plan whose failed
  steps are all `automatic` or `queued` isn't in **Needs you**.

### Resuming by hand

Use **Resume…** on the run's card or evidence run, `POST /api/runs/{id}/resume`, or
`proofkin runs resume <id> --profile boss` while the agent isn't running. You can run a
failed step on another peer or folder (`--on STEP=@peer:folder`) or send its work back
(`--send-back STEP --note "..."`). In **Resume…** or the API, any step that runs again, not
only one its timeout cancelled, can also run with a new timeout (**Timeout**, prefilled
with its current one, or `{"how": "again", "timeout": "2h"}` for the step). A failed step can
also run on another model or reasoning effort its peer or squad allows: **Model** and
**Reasoning** in **Resume…**, `--model STEP=MODEL` and `--effort STEP=EFFORT`, or
`{"how": "again", "model": "claude-opus-5.5", "effort": "high"}`.

A resume by hand takes over a pending automatic one: the boss's retry is dropped
(`automatic resume of run <id> was turned off or taken over`).

### A failed step while its run goes on

A failed step can't be resumed until its run stops, but it needn't wait for you (#2961). Its
card says what comes next:

- Where an automatic resume will follow, it says so and names the step it waits for, for
  example `Tries again when add ends (automatic resume 1 of 2), with twice the time` (a
  step its timeout cancelled runs again with twice its timeout). The plan isn't under
  **Needs you**.
- Otherwise it offers **Try again when the run stops**. That queues a resume with the
  choices of the **Resume…** dialog: the step, **Run it again** or **Send its work back**,
  a new timeout and, for a step with kept work, **Start over instead**. Proofkin makes the
  resume once the run's last step ends; the card
  names the step it waits for. The queued resume replaces the automatic one, is kept across
  a restart of the boss, and can be cancelled on the card. A plan waiting on it isn't under
  **Needs you** either.
- **Try again now** (#2962) is offered beside it for a step that timed out after making
  progress (kept work or edits), only while the run goes on. It runs the step again now,
  inside the running run, from its kept work and with twice its timeout, without waiting
  for the run's other steps. The steps skipped behind it go back to waiting. A step that
  failed for another reason, such as a check that found a problem, or timed out with no
  progress, doesn't offer it, and the action refuses it and says why. The retry survives a
  restart of the boss.
- In the API, `POST /api/runs/{id}/queued-resume` queues it (the body of
  `POST /api/runs/{id}/resume`) and `DELETE /api/runs/{id}/queued-resume` cancels it. When
  the boss makes it, the feed says `Made the resume queued for run <id>: run <next>`; if it
  can't, `run <id> needs the owner: could not make its queued resume: <why>`. Cancelling the
  run drops the queued resume too.

A step its timeout cancelled after its model made edits can also be tried again now, in the
run that is still going (#2962). It runs again on the member that kept its unfinished work,
going on from that work, or on another member given that work as a patch (#4837), with twice
the timeout of its last attempt; its card says
`tried again now with timeout=<new>: its timeout=<old> cut it short after <n> edits` (without
the edits when its member reported none). When the other member can't be given that work, the card
goes on with which work and why, such as `it isn't given 1 edit kept on <member>: its patch may
lack what an attempt before it left (3 edits kept on <member>)` (#4923): the work stays on the
branches of the member that kept it. The
steps skipped behind it, and those skipped behind them, wait again and start once it is done.
A step that is also behind another failed step stays skipped. This survives a restart of the
boss. A resume queued for the run no longer runs the step once the run stops, and is cancelled
if it named only that step. The boss refuses other steps and says why:

- `it didn't time out`: for example its checks failed. Resume the run once it stops.
- `it made no progress before its timeout cancelled it, or its member kept none of it: there is no
  kept work to go on from`: resume the run once it stops.
- `its run already ended`: resume the run instead.

On the card, **Try again now, with twice the time** does it, next to **Try again when the run
stops**; a refusal shows on the card in those words. In the API,
`POST /api/runs/{id}/steps/{step}/retry-now` does it, and a failed step's `retry` in
`GET /api/state` has `now: true` where it is offered.

If **Try again now** seems to do nothing, the card may say one of these (#4431). They aren't
errors: the retry may still happen.

- `Asked: the run takes it at its next look`: the run was too busy to take the ask within a
  few seconds. The ask stays with it, and it takes it at its next look.
- `The boss may still try step <step> again: its card changes when it does`: the page waited
  10 minutes with no answer, or the connection dropped before one came, so it can't tell whether
  the ask reached the boss.

Wait for the card to change: **Try again now** stays away until the step's state changes. Once
the run tries the step, the card says `tried again now with timeout=<new>: …`.

To see what happened, look in the boss's log. It has one line for each ask, written once the
ask has its final answer:

```text
try again now, run <id> step <step>: asked <time>, taken <time>, answer: tried again with timeout=2h
```

- A long time between `asked` and `taken`: the run was busy. When it took more than 10 seconds,
  the line ends with what the run spent most of that time on, such as `; the run was starting
  step <step> for 38s` or `; the run was saving the run for 12s`.
- `never taken`, then `refused: <why>`: the boss refused it itself, or the run ended first.
- No line: the run hasn't taken the ask yet, the boss restarted before it did (an ask isn't
  kept across a restart), or the request never reached the boss, for example because it waited
  in the browser or the boss was stopped. After a restart, or if the card still doesn't change,
  reload the page to get
  the button back. Asking again is safe: it joins an ask that still waits, so the step is tried
  again once.

A run is resumed once. A second resume is refused:

- `run <id> was already resumed in run <next>`: resume the newer run instead.
- `run <id> is still going: it can be resumed once it has stopped` (queue the resume with
  **Try again when the run stops** instead, [above](#a-failed-step-while-its-run-goes-on))
- `run <id> is being resumed by run <next>, which is still going`
- `every step of run <id> is done: there is nothing to resume`
- `run <id> is another agent's: only the agent that ran it resumes it`

### Holds on a resumed run

A resumed run keeps the merge holds and step holds of the steps it reuses or runs again
(#2454), with the same who, from where and since when. It does the same on all three ways in:
the automatic resume after a member stopped (hibernation, an upgrade, a lost connection),
**Resume…**, and a lead session's `resume_run`.

- The new run's card shows **Merge held** and **Release hold…** as the old run's did, from the
  moment the card appears. The boss merges the pull request only once a person releases the
  hold there.
- The audit, in `proofkin audit` and the web UI's audit log, says each hold carried over, for
  example `Merge held by you from the web UI: step ship of run <new id>, carried over from
  plan 1953's run <old id>`. A step hold reads `Step held by …` the same way.
- If a hold can't be carried over (the plan no longer has its step, or the step isn't a pull
  request step now), each pull request step the new run runs holds its merge itself, and its
  hold says why: `step <id>'s merge hold (the plan has no step <id>) couldn't be carried over
  from run <old id>`. Release it as any merge hold.
- A paused plan stays paused on the new run: it doesn't go on or merge until you resume it.
- A run saved before #2454 kept no holds with its record. It carries the merge holds the audit
  log says it had at its end, each with its who, from where and since when: its own, and those
  the web UI, a lead or `proofkin pr` audited without a run for its step's pull request. Its
  step holds weren't audited, so they don't carry over: pause those steps again on the new
  run's cards. A lead's hold that carried over isn't released by its review round: release it
  yourself.
- `proofkin runs resume`, and an automatic resume on an agent without its web UI, can't
  release a hold. They refuse a run that would carry a merge hold someone took, a step hold or
  the plan's pause, naming each: `run <id> was not resumed: it would hold step ship's merge
  (held by you), which only the web UI releases`. Resume it in the web UI.

### A pull request that merged just before its peer stopped

If the pull request merged, or closed, before its peer stopped, there is nothing left to
follow. The resume doesn't take it over: it sees the pull request merged and only closes
the step (`Pull request #12 was merged: <url>`).

### A step stopped with "no longer waits for it"

A worker stops a plan step with `task stopped: boss no longer waits for it` when the boss
reconnected and didn't send the step again in time. After a restart of the boss, this is
what happens:

- As the boss starts, it reads the steps its kept runs still wait for at peers from
  `runs-in-progress\`. As it connects to each peer, it names the ones that run there, before
  any run goes on.
- The worker keeps each named step past its 120 s grace until the run sends it again, up to
  30 minutes from that connection. A named step that isn't sent again by then is stopped.
- A step no kept run names is still stopped after the 120 s grace.
- A kept run that doesn't go on, or ends before it sent a step again, lets go of its
  named steps: each worker is told to stop its own.

A kept step can still come back `no longer waits for it`: its worker is on an older release
and ignores the names, or its 30 minutes ran out. If that happens within 20 minutes of the
boss's start, the step is resumed automatically. It is a machine reason, not the step's own
failure: the run sends the step again as new work, and a pull request step goes on with its
pull request. Neither its plan nor the plans waiting for it wait for a person, and this is no
[automatic resume](#when-the-boss-resumes-on-its-own) of the run: it goes on as the same
run. The step's card and the feed then say:

- Card, in **Tasks** and on the plan graph: a **Resumed automatically** badge, then `w2 had
  stopped it with “no longer waits for it” before the restarted run sent it again, so it is
  sent again as new work, for machine reasons, not as a failure`. The step's note says the
  same.
- Feed: `Plan run <run>: step <step> w2 had stopped it before the restarted run sent it
  again: it is sent again as new work, for machine reasons`.

The other cases:

| Card | What happened |
| --- | --- |
| `Sent again to w2 after the restart` | The run sent the step again, and w2 went on with it or sent the result it kept. The feed says `Plan run <run>: step <step> sent again to w2 after the restart`. |
| `Not sent again to w2 after the restart: its run had ended first, and w2 is told to stop it` (a warning) | The run ended before it sent the step again. The feed says the same as a warning. |
| `Not sent again to w2 after the restart: its run doesn't go on after the restart, and w2 is told to stop it` (a warning) | The kept run couldn't go on. The feed first says `Plan run <run> doesn't go on after the restart: <why>`. |

If a step still stops this way:

- **More than 20 minutes after the boss started**, or **without a restart** (the boss's
  connection dropped and came back), the step fails as before. Resume the run
  ([Resuming by hand](#resuming-by-hand)).
- **Upgrade the worker.** A worker on an older release keeps only the 120 s grace. The
  **Peers** list marks it **older than this boss**; upgrade it with **Upgrade to vVERSION**
  or `proofkin peers upgrade <name> --profile boss`.
- **Check what held the boss's runs back.** A run goes on once its peers have connected
  again, or after 30 seconds. If the run sent the step more than 30 minutes after the
  boss connected to its worker, the worker had stopped it. Read the feed from the boss's
  start for what it waited for.

## A worker that can't build

**Symptoms.** On one worker, `clippy` fails within seconds, or tests time out (`timed out
after 1800s`), while the same commit's CI is green. Or the boss says so before a step runs:

- **Peers** shows a warning chip on the worker, such as
  `app: Rust 1.93.1, needs 1.94: its clippy and test checks will fail`, or
  `app: Rust 1.94.0 without clippy: its clippy check will fail`;
- the plan check warns `verify=clippy will fail on worker's 'app': …`;
- a squad or `#any` step's progress says `worker skipped in 'app': …` and the step went to
  another member.

The agent measures this at start, when the folder's checks change, and at most hourly, so
a fix shows within the hour; restart the agent to see it at once.

**Cause.** The worker builds with the Rust toolchain rustup picks in its folders:

- linked repositories are cloned into `~/.proofkin-repos/<profile>/<name>`;
- each task's worktree is under `~/.proofkin-worktrees/<profile>`;
- with `PROOFKIN_HOME` set, both live under it;
- with a [work folder](work-folder.md) set, they are in `<work folder>/repos/<profile>` and
  `<work folder>/worktrees/<profile>`.

rustup uses, in order: `RUSTUP_TOOLCHAIN`, a directory override, the repository's
`rust-toolchain.toml`, then the machine's default. Without the others, that is the default,
which may be an old pinned version or another target. `rustup update stable` updates the
`stable` toolchain but doesn't change the default.

**Diagnose.** On the worker's machine, as the user that runs the agent:

```powershell
proofkin doctor --profile worker
```

For each folder whose checks run Cargo, its `rust <folder>` and `rust <folder> worktrees`
lines name the toolchain, where it comes from, `rustc`'s version against the repository's
`rust-version`, whether `clippy` and `rustfmt` are installed when a check uses them, and
the fix for what is wrong. It changes nothing. By hand, the same question is:

```powershell
cd $HOME/.proofkin-repos/worker/app;   rustup show active-toolchain
cd $HOME/.proofkin-worktrees/worker;   rustup show active-toolchain
```

Each names the toolchain and why rustup chose it: the default, a directory override,
`RUSTUP_TOOLCHAIN` or a toolchain file. Run it in the worker's agent's environment: a
`RUSTUP_TOOLCHAIN` set only there doesn't show in another terminal. These are the default
places: with a [work folder](work-folder.md) set, use `<work folder>/repos/worker/app` and
`<work folder>/worktrees/worker` here and in the fix below.

**Fix.** Either:

- set a directory override on both folders. It covers their subfolders, so every new
  worktree too. It needs no restart, and leaves the machine's default alone:

  ```powershell
  rustup override set stable --path $HOME/.proofkin-repos/worker/app
  rustup override set stable --path $HOME/.proofkin-worktrees/worker
  ```

- or set `RUSTUP_TOOLCHAIN=stable` in the environment the agent starts with (for a
  sign-in service, the user's environment), then restart the agent.

A directory override and `RUSTUP_TOOLCHAIN` both win over a repository's
`rust-toolchain.toml`. If the repository pins its toolchain, install that one instead
(`rustup toolchain install <version>`).

**Verify.** Run a one-step plan on that worker that changes no files and runs the
folder's checks (here named `fmt` and `clippy`):

```text
check @worker:app verify=fmt,clippy Change no files. Reply DONE.
```

It passes once the toolchain builds. The first run after the change is a full build, so
give it time.

**Other stacks.** For a folder whose checks run Node, Python, Go, .NET, Java or make, the
chip, the plan check's warning and the skipped member's reason name the tool instead, with
its fix (`web: pnpm isn't installed: its test check will fail; fix: corepack enable pnpm …`).
Doctor's `node web`, `pnpm web` or `python svc` lines give each tool's version against what
the repository asks for (`engines`, `.nvmrc`, `requires-python`, `.python-version`,
`go.mod`, `global.json`) and the fix. The agent looks tools up on the `PATH` it started
with: after installing one or changing `PATH`, restart the agent.

**Hooks.** A step whose `verify=` has `hooks` fails, without running the hooks, when the
member lacks the tool its repository's hook setup needs (`pre-commit`, `lefthook`, or Node for
husky) or its hook environments. The check's output says what is missing, on which member and
how to install it, and Doctor's hook lines say it too. Install it on that member and restart
its agent, or drop `hooks` from `verify:`
([Git hooks](connect-repository.md#git-hooks)). It also fails, naming the hooks it found, on a
member with no sandbox to run them in: on Linux, install Bubblewrap (the `bubblewrap` package)
and allow unprivileged user namespaces; Windows has no such sandbox yet, so leave `hooks` to
Linux or macOS members.

**A model's own builds (Windows).** When a model builds or tests Rust code in its shell on a
Windows worker and stops at `linker 'link.exe' not found` or `failed to find tool "cl.exe"`,
run `proofkin doctor` on the worker. Its `model linking (Rust)` line says `OK` only when the
Copilot CLI starts with the `PATH`, `LIB`, `INCLUDE`, `LIBPATH` and `VCINSTALLDIR` of a
Visual Studio developer prompt and the model's sandbox reads the folders they name in Visual
Studio and Windows Kits; otherwise it says what is missing. The agent finds them when it
starts: after installing or updating Visual Studio, restart the agent.

**A tool that a model's shell doesn't have.** `proofkin doctor` lists the tools a model's
shell needs, as they answer in its sandbox, with what helps for each that is missing
([what each line means](#a-tool-a-models-shell-needs-is-missing)).

**A build script that downloads.** A model's shell has no network and can't read the user's
cache folder, so a crate whose build script downloads something fails there. Proofkin's own
repository had one: `copilot-sdk`, whose build script downloads the Copilot runtime. Builds of
this repository don't download it, and so work in a model's shell once the crates are cached:
`.cargo/config.toml` sets `COPILOT_SKIP_CLI_DOWNLOAD` for every build, inside the sandbox and
outside it (issue #4914). Don't set it to another value in one environment: Cargo builds the
crate again each time the value changes. Proofkin doesn't need that runtime: it starts the
Copilot CLI that `COPILOT_CLI_PATH` names, else `copilot` on `PATH`, and without one says
`Copilot CLI not found`.

**Cargo doesn't start in a model's shell.** When a model reports that Cargo can't create
`~\.rustup` or `~\.cargo`, the toolchain home may be a junction or symbolic link (into a Dev
Drive, say). This also applies to a link in the path set by `RUSTUP_HOME` or `CARGO_HOME`.
Proofkin starts the Copilot CLI with the reachable homes set to their resolved folders and
the resolved Cargo `bin` first on `PATH`, so a model's tools can run without going through
the link. `proofkin doctor` shows an `OK` line for each working toolchain link, naming the
home and the settings the CLI gets. Unlinked homes get no line. Restart the agent after
moving a home or changing a link.

If the target is missing, can't be read or can't be reached by the sandbox, doctor shows a
`MISS toolchain home` line, and the agent warns when it starts. Each names the home, where it
leads if known and what to do. If the target can't be read, check the link and the folder's
permissions. Where the target is missing, Cargo can't use it outside the sandbox either:
mount the drive it is on, link the home to the folder the toolchain is in, or set
`CARGO_HOME` or `RUSTUP_HOME` to that folder by a path with a drive letter. Where Rustup's
home holds Cargo's home or a credential folder, move it to a folder of its own and set
`RUSTUP_HOME` to it. Where Cargo's home is or lies in a credential folder, by its name or
where it leads, move it out and set `CARGO_HOME` to its new folder. An agent sees these
variables as they were when it started: restart it after setting them.

## A tool a model's shell needs is missing

([#4895](https://github.com/mcbelton/proofkin/issues/4895).) **Symptoms.** A worker's
**Details** on **Peers** have a `MISS` line for a tool, or `proofkin doctor` prints one on its
machine. Without PowerShell 7, a Windows worker's row says that it takes no Copilot step with a
shell: a squad's step goes to another member, and waits if none has it, as does a step pinned to
the worker. Read-only steps, and Claude's and Codex's, are still taken.

**Diagnose.** On the worker's machine, as the user that runs the agent:

```powershell
proofkin doctor
```

It asks each tool for its version **in the model's sandbox**, which takes up to a minute or so:
Node.js, Git, Rust, and on Windows PowerShell 7, Python, MSVC and the Windows SDK. Each gets
one line, and a `MISS` ends with the command or the sentence that helps:

| The line says | What it means | What helps |
| --- | --- | --- |
| `5.1.… is too old: it needs 7.4.0 or later` | The machine has no PowerShell 7 that will do, so its shell is Windows PowerShell. One from the Microsoft Store or installed for one user doesn't count: the sandbox can't start it, though it runs in your terminal. It needn't be removed. | `proofkin setup`, which downloads one, or the line's command, which installs one for all users. |
| `not found` | No such program is on the shell's `PATH`. A Python installed for one user only [never counts](install.md#python), so it says this of one too. | For Node.js and Python, `proofkin setup` downloads one. Proofkin doesn't bring Git or the Rust tools: install them as the line says. |
| `it can't be started in the sandbox` | The machine has the tool, but where the sandbox can't run it: an install for one user, say. | Install it for all users. |
| `16.20.2 is too old: it needs 18.0.0 or later` | The first one on `PATH` is too old. | Update it. |
| `it didn't answer in 60 seconds and was stopped` | It hangs in the sandbox. | Try again when the machine is less busy, then install it again. |
| `it said no version` | Another program of that name answered, or the tool failed. | Install the tool as the line says, or install it again. |
| ``it starts in the sandbox, but `python3` doesn't run it`` | The chosen Python works by its full path, but a model that types `python3` gets another program or none. Until both names run it, a Python that worked before stays in use. | Let Proofkin write in `tools\python3` beside the program or in `%LOCALAPPDATA%\proofkin\tools\python3`, with no link or credential store there, and have your security program allow the `python3` in it. |
| ``it starts in the sandbox, but `python` doesn't run it`` | The same of `python`. | Remove any other `python` from the folders of PowerShell 7 and Node.js, which come first on the shell's `PATH`, or install Python for all users again. |
| `it said its version but failed` | The tool starts but is broken. | Install it again. |
| `it said its version, but not whether its command succeeded` | The Copilot CLI didn't say how the command ended, so the tool isn't known to work. While the machine has a PowerShell 7 that will do, the worker still takes steps with a shell. | Update the Copilot CLI. |
| `7.8.0-rc.1 is a preview: it needs a release` | The shell is a preview of PowerShell, which never counts. | The line's command, which installs a release for all users. |
| `a model's shell didn't start` | Nothing is known of the tool: the Copilot CLI is missing, failed or took too long. While the machine has a PowerShell 7 that will do, or when an earlier check found no sandbox, the worker still takes steps with a shell. It checks again after 5 minutes, then ever later, up to an hour. | `proofkin doctor` on that machine, which says why. |
| `its command didn't run in the sandbox` | Nothing is known of the tool: the sandbox is what to mend. While the machine has a PowerShell 7 that will do, the worker still takes steps with a shell. | On Linux install Bubblewrap; elsewhere update the Copilot CLI. |
| `the sandbox of a model's shell doesn't start` | The machine has no sandbox the Copilot CLI supports, so nothing is known of the tool. The worker takes such steps with or without a PowerShell 7, and they run without the shell tool. | The same. |

For Rust, the MSVC tools and the Windows SDK, see also
[a worker that can't build](#a-worker-that-cant-build).

**Proofkin couldn't bring PowerShell 7, Node.js or Python.** The worker's line on **Peers** then also
says why, and so do `proofkin setup` and the agent, in its terminal. The agent tries again while it
runs when the reason may pass (no network, a broken, refused or blocked download, a busy folder):
after 5 minutes, then ever later, up to an hour. When the disk is full or the folder can't be
written, it tries once an hour. Else it tries at its next start; `proofkin setup` tries at once.

| It says | What helps |
| --- | --- |
| `no network: could not reach …` | Get the machine online, or allow HTTPS to that address. |
| `… blocks the download: allow …` | A proxy, a firewall or a security program stands in the way. Have its administrators allow `github.com`, which sends the download on to `*.githubusercontent.com`, and `nodejs.org`; or install the tool yourself. |
| `wrong checksum: …` | The download isn't the file this release names, so it wasn't unpacked. Try again, or on another network. Never work around it: if it goes on, [say so](https://github.com/mcbelton/proofkin/issues). |
| `the disk is full`, `its folder can't be written` | Free some space; check that you may write in `tools` beside the program, and that nothing else is in the place of the tool's folder there: a link, a file or a folder that Proofkin didn't make. |
| `its program is gone from its folder: a security program may have removed it` | Remove that version's folder, have the security program allow it, and try again. |
| `its folder can't be used, as with a credential store in it: …` | Don't remove that version's folder: it may hold credentials. Look at what is in it, move what isn't the tool's elsewhere, and try again. |
| `another Proofkin process kept its folder busy` | Try again. If it goes on, restart the process that hangs. |

Nothing comes while [`bring_tools`](settings.md#bringing-the-tools-a-models-shell-needs-bring_tools)
is off, nor from `proofkin setup --no-tools`.

**When it works again.** The worker finds a PowerShell 7 that came since within a minute, checks it
in the sandbox and takes steps with a shell again, without a restart. After installing Git, Node.js
or Rust, restart the agent: it keeps the `PATH` it started with. Then `proofkin doctor` and the
worker's **Details** say `OK`. A one-step plan that runs a command and changes no files shows the
rest.

**A command that succeeded is reported as failed (exit code 1).** This came from Windows
PowerShell 5.1: a program that writes to its error stream, as Cargo does for its progress, in
a command with `2>&1`, ended with 1. PowerShell 7 doesn't do that: a failure there is a real one,
with the program's own exit code.

## A test the sandbox blocked

**Symptoms.** A step's or pull request round's model reports that a test failed in its shell
because the sandbox blocked it, while the same test passes in the checks after the model or in
CI:

- loopback or network access: it couldn't bind or connect to `127.0.0.1`, `localhost` or
  another address (`Permission denied`, `connection refused`, or the sandbox's own message);
- on Windows, Git's `sh.exe`: a test fails in about half a second at its setup's `git clone`
  with `0xC0000022` (see [a test that fails at its git
  clone](#a-test-that-fails-at-its-git-clone-in-the-sandbox)).

**Cause.** The model's shell runs in [the shell sandbox](security-model.md#the-shell-sandbox-full),
which blocks loopback with the rest of the network. It stays blocked: loopback would let a
model reach the agents' own loopback services, their MCP server, A2A and the web UI. On
Windows it also denies the named objects Git's MSYS `sh.exe` creates, which aren't files, so
no sandbox policy for a path allows them. The model's tests that need these aren't broken;
they can't run in its shell.

**Fix.** Such a test runs through the model's checks tool, `run_check`, outside the sandbox,
as the checks after the model do. At `full` access, with Copilot or Claude, for a plan step
with checks and each pull request round (review, CI fix, merge), the tool runs:

- the step's checks with a fixed command;
- check `changed` on the workspace as it is now (not in a round, but in a CI fix of the
  claims, which also gets check `claims gate`:
  [a failure of the claims gate alone](ci-fix-logs.md#a-failure-of-the-claims-gate-alone));
- up to 20 tests named in one call: Rust tests by their full names, test target files
  `tests/NAME.rs` or their module and included files under `tests/` (the whole target),
  and Node.js test files under `tests/` ending in `.test.cjs` or
  `.test.mjs`. A name with a space, a shell character, a backslash or a `..` segment, an
  absolute path, a path outside `tests/`, or an argument the tool doesn't take is refused
  before anything runs;
- with a `cargo test` check, Rust tests by `TARGET::NAME` as the claims name them:
  `pull_reviews::NAME` for a test in `tests/pull_reviews.rs`, `lib::MODULE::NAME` for a unit
  test (its `tests` module may be left out), `bin::NAME` for a binary's; a unit test's full
  name (`ui::tests::NAME`) runs the library's test even beside a `tests/ui.rs`. The tool lists
  the target's tests first and runs the call's tests only if each is listed; otherwise it says
  which name its target doesn't list, and none runs;
- one named test up to 100 times in a row (`repeat`), to prove a fix of a flaky test: it
  stops at the call's time limit and answers with the runs it made, how many passed and
  failed, the slowest run and what the first failure printed.

Each call is one run of at most 30 minutes in the workers' check slots, and a task has at
most 10, its retries included. A plan step's or round's instructions already point its model
to the tool, and a CI fix's prompt names the tests that failed in CI. A model that still runs
such tests in its shell can be told in the step's text to run them with `run_check`. Where the
tool isn't offered (Codex), or where it runs no Rust tests by name (the folder has no
`cargo test` or `cargo nextest run` check with options only), the checks after the model
still run those tests. Names by `TARGET::NAME` need a `cargo test` check: with
`cargo nextest run`, name tests as nextest prints them. A round or step that should have the
tool and doesn't says so ([a step or round without the checks
tool](#a-step-or-round-without-the-checks-tool)).

**Verify.** The tool's answer says how each named test went, or how a loop went. What the
model learns from it is never evidence: the step passes or fails on the checks the runtime
runs after the model, and only those are in its evidence.

## A shell command that was refused

**Symptoms.** A `full` task's model reports that Proofkin refused a shell command before it
ran, and the message names a word of the command and why.

**Cause.** The scan of a command's text stops a command that plainly names a place outside
the workspace. A word is refused for its place only if something is there: a file or folder
by that path exists outside the workspace, or its parent folder does and isn't the drive's
root. A word that names nothing, such as `\r\n` in quotes, a PowerShell range or a regex, is
not refused. What is always refused: the home folder and its variables, credential files,
`.proofkin/profiles`, a full path that exists outside the workspace, `..` as an argument that
leads out, and UNC and device paths. A refusal cancels the model's other calls sent with it
([the rule](security-model.md#when-a-shell-command-is-refused)).

**Fix.** Do what the refusal says:

- name files in the workspace, with a relative path;
- for a temp folder, use `$env:TEMP`, `$env:TMP`, `%TEMP%`, `%TMP%` or `$TMPDIR`: it is
  `.proofkin-tmp` in the workspace, as when the command runs;
- don't fetch a URL: the network is off in the sandbox.

`..` counts from where the command is: after a `cd` to a folder the check can read, from that
folder. Where the host's sandbox can't deny paths, or there is no sandbox, the stricter
reading of written text and URLs stays.

## A command that is told as blocked by the sandbox

**Symptoms.** A failed command in a model's shell ends with text that starts `sandbox is
active and blocked this command`, and goes on to say not to try workarounds and to ask the
user to update the sandbox policy
([#4915](https://github.com/mcbelton/proofkin/issues/4915)).

**Cause.** The Copilot runtime adds that text on a guess, also to commands that failed for
other reasons: a build script that tried to download something, a test that opens a socket on
this computer, a pipe that had nothing blocked at all, or a test that failed for its own
reason. What [the shell sandbox](security-model.md#the-shell-sandbox-full) blocks hasn't
changed; only the text is unreliable.

**What Proofkin does.**

- A model is told at the start that the runtime adds this text to commands that failed for
  other reasons too, and to read the command's own error first: without a network, socket or
  *access denied* error, the sandbox wasn't the cause, and it goes on as with any failed
  command.
- Activity leaves the text out of a command's output. The reason it shows comes from the
  command's own output, redacted like the rest of the activity log.
- The count of an attempt's failed commands in the **Activity…** dialog tells these kinds
  apart, a missing permission (a blocked path) first: *6 commands (5 failed: 1 missing
  permission, 1 no network, 1 blocked socket, 2 ordinary failures)*. If all are ordinary, it
  says only how many failed.

**What a row says, and what to do.**

| Activity says | What it means | What to do |
|---|---|---|
| The sandbox has no network, and if the output names the host, *: couldn't reach HOST* | A model's shell has no network, so what the command downloads must already be there. | Have the dependencies cached, or a build that doesn't download. Don't look for a way round: the network stays off. |
| The sandbox blocks sockets on this computer | A test opened a socket, on loopback or another local address. | Such a test runs with `run_check`, outside the sandbox ([a test the sandbox blocked](#a-test-the-sandbox-blocked)). |
| The sandbox blocks this path: PATH | The command reached a path the sandbox doesn't grant. | Check whether the task should reach that path at all, and which access its folder is shared with ([the shell sandbox](security-model.md#the-shell-sandbox-full)). Credential folders stay unreadable. |
| Only that the command failed | Its output names nothing that the sandbox blocked. On Windows that includes a program that couldn't be replaced, as it may still run. | Open the command's line in the step's **Activity…** dialog, read its output and fix the cause, as for any failed command. |

## A step or round without the checks tool

**Symptoms.** A plan step's or pull request round's card warns `Checks tool unavailable: …`
or `Checks tool not offered: …`, and that tests that need loopback, or Git's `sh.exe` on
Windows, can't (or couldn't) run in the model's shell, only in the checks after it. Its model
ran those tests in its shell and they failed
([a test the sandbox blocked](#a-test-the-sandbox-blocked)), or it didn't run them at all
(issue #2781).

**When a step or round offers the tool.** All of these must hold:

- the worker has its `task-checks` program: the one `proofkin task-checks` starts, from the
  worker's own install;
- the step or round has `full` access, and, for a step, a check the tool runs (a check with
  a command of its own, or a `cargo test` check for tests named by `TARGET::NAME`);
- the provider isn't Codex.

If one doesn't, the model works without the tool, and its card says why while it works and
while the checks after it run:
`checks tool not offered:` no task-checks program, the task (or round) lacks full access,
the task has no check the tool runs, or the provider is Codex.

The tool must also start. Before the model runs, the agent starts the tool's server once
itself, with the MCP handshake and its tool list. If it exits at start, doesn't answer
within 30 s, refuses the handshake or serves no `run_check`, the model works without it:

- the card says why, for example `checks tool unavailable: task-checks exited 2 at start:
  error: unexpected argument '--named-tests' found` (its exit code and first line on stderr,
  with secrets hidden);
- the step's output or the round's result ends `Its model worked without the checks tool
  (…).`, so the card's warning stays after the step or round ends;
- its prompt doesn't mention `run_check`: the model isn't told to run tests through a tool
  it doesn't have.

Only the checks the runtime runs after the model count either way, and they run outside the
sandbox, so the step or round still passes or fails on them.

**A check the tool left out.** The tool serves only checks whose names have letters, digits,
`-`, `_` and `.`. It leaves out any other and still serves the rest; the tool's description,
its answer to a call naming that check, and the step's or round's activity and result say
`checks tool left out check "…": …` (issue #3052). That check still runs after the model.

**A mismatch of versions.** The checks tool runs only at the agent's own version. On
[agents that share one install](internet-p2p.md#shared-install-upgrades), another agent of the
install may have upgraded the binary under a running agent that hasn't restarted onto it.
The running agent then starts the tool from the binary it runs from, while that can still be
started (on Linux through `/proc`, on Windows under the `.old-` name the upgrade moved it
to). Otherwise it starts the install's binary, which refuses to serve it with a message
naming both versions, such as `task-checks v0.56.18 refuses agent v0.56.17: restart the
agent after the upgrade`, and the card shows that as above. An install's binary from before
this check exits with `unexpected argument '--agent-version' found` instead. Either way it
never serves another release's agent silently.

**Fix.** Read the reason on the card. For a version mismatch, restart the older agent onto
the install's version, or upgrade it (`proofkin peers upgrade <name> --profile boss`). A
peer that holds pull request branches [upgrades between
rounds](pull-request-branch-holder.md#a-peer-that-holds-branches-upgrades-between-rounds).
For another failure at start, compare the install binary's `proofkin --version` with the
agent's version on its card. For `not offered`, give the step `full` access, a check with a
command, or a Copilot or Claude model. Tests that need loopback in the meantime wait for CI,
or for a round on a member that has the tool.

**Verify.** The next step's or round's card has no checks tool warning while its model
works.

## A test that fails at its git clone in the sandbox

**Symptoms.** On Windows, a step's or pull request round's model reports that a test failed
in its shell in about 0.5 s, at its setup's `git clone`, before it reached the code it tests.
The sandbox denies `NtCreateDirectoryObject(\BaseNamedObjects\msys-2.0…)` and the test reports
`0xC0000022` (access denied). The same test passes in the checks
after the model and in CI. In Proofkin these are the tests in `tests/pull_reviews.rs` and
`tests/azure_repos.rs`, and the parts of `tests/agents.rs` that clone a local repository
(issue #1940).

**Cause.** A `git clone`, fetch or push over a local path starts Git's MSYS `sh.exe`, which
creates named objects under `\BaseNamedObjects`, and the shell sandbox denies them, as
[a test the sandbox blocked](#a-test-the-sandbox-blocked) says. The test isn't broken; it
can't run in the model's shell.

**Fix and verify.** Run the test through the model's checks tool, `run_check`, as
[a test the sandbox blocked](#a-test-the-sandbox-blocked) says, which also says what it takes
to be offered and that its answer is never evidence. For these tests:

- to see whether one passes, name it as the claims do: `pull_reviews::NAME`,
  `azure_repos::NAME` or `agents::NAME`;
- to see how flaky it is, as a stress step does, give it alone with `repeat` N.

A version of Proofkin without the checks tool, or where it isn't offered (Codex): don't run
these tests in the model's shell; rely on CI and on the checks after the model, which run
outside the sandbox. A version whose tool has no `repeat` or `TARGET::NAME` still runs such a
test by its full name or its file (`tests/NAME.rs`), but can't loop it.

## A worker short of disk space

**Symptoms.** A worker's tasks and checks wait, saying
`waiting for disk space: 8.2 GiB free, the floor is 10 GiB`; its machine line under
**Connected peers** shows little disk free; or its **Details** show a large footprint
(`Footprint: 120 GiB · …`), or a last cleanup that couldn't remove something, in amber.

**Cause.** What the worker's tasks leave: its worktrees' build caches (a build tree such as
Cargo's `target/` can take tens of GiB), its task branches and the model's session logs. Its
housekeeping removes them by its owner's limits, hourly and when a task ends
([Housekeeping](housekeeping.md)), but the limits may keep more than the disk holds, or a pass
may have failed to remove something.

**Diagnose.** On the worker's machine, as the user that runs the agent:

```powershell
proofkin worktrees --profile worker                     # what takes the space, and the last cleanup
proofkin worktrees --clean --dry-run --profile worker   # what a cleanup would remove now, and why
```

The first lists, under its **Last cleanup** line, each thing the last pass couldn't remove or
look at, with why. The second lists what a pass would remove now, and the task branches it
keeps, each with why.

**Fix.**

- `proofkin worktrees --clean --profile worker` cleans up now, keeping what the running
  agent's tasks use.
- To keep less, lower the worker's limits, for example
  `proofkin agent limits --keep-idle-caches 12 --cache-cap 20GiB --keep-session-logs 3 --profile worker`.
  Only the worker's owner can: no boss changes them
  ([the four limits](housekeeping.md#the-four-limits)).
- For what a pass couldn't remove, fix what its reason says (a file another program holds
  open, say): the next pass tries again.

Under the disk floor, the worker doesn't wait for a pass: it removes its idle worktrees' build
caches at once, the least recently used first, until it has the floor plus 5 GiB free.

**Verify.** `proofkin worktrees --profile worker` shows the smaller footprint, and the boss's
**Details** show it within 10 minutes. Tasks waiting for disk space start once free space is
back over the floor.

## A worker whose builds run slow

**Symptoms.** On one worker, a folder's checks take much longer than the same commit's on
another machine, or `proofkin doctor --profile worker` has `MISS` lines for the profile's work
folders: `dev drive`, `antivirus`, `wsl file system`, `spotlight` or `time machine`.

**Cause.** The worker builds in its profile's work folders: its worktrees, its clones and the
toolchains' caches. Where they are costs the checks time, for a reason of each OS:

- Windows: a volume that isn't a Dev Drive, where Defender scans every file a build writes as
  it is written.
- WSL: a folder under `/mnt/`, on Windows' file system, which WSL reaches over 9P.
- macOS: Spotlight indexes the folders, or Time Machine backs them up.
- Linux: an endpoint agent, where the machine has one, scans them. What it scans is your
  organization's security decision, which Proofkin never changes.

**Diagnose.** On the worker's machine, as the user that runs the agent:

```powershell
proofkin doctor --profile worker
```

Its `Work folders of profile worker …` lines say, for each problem, what it costs and how to
fix it ([what each line says](doctor-work-folders.md)). Its `antivirus` line gives what
Defender, or the endpoint agent, took of the processors during the profile's last checks: it
says `not measured yet` until some of the profile's checks have run.

**Fix.** Stop the worker's agent, then:

```powershell
proofkin setup work-drive --profile worker --dry-run    # the steps, changing nothing
proofkin setup work-drive --profile worker              # asks before it changes anything
```

On Windows it makes a Dev Drive and moves the worktrees, clones and toolchain caches onto it.
In WSL it moves the worktrees and clones off `/mnt/`, and on macOS it keeps Spotlight and Time
Machine out of them. It never changes antivirus exclusions ([work
drive](work-drive.md)). Start the agent again. On Linux, ask the machine's administrators
whether the endpoint agent can leave the work folders out, as the `antivirus` line says.

**Verify.** `proofkin doctor --profile worker` shows `OK` lines, and its `antivirus` line
follows what the profile's next checks measure. When the move freed processors, the boss may
suggest a higher task budget for the machine ([after the move](work-drive.md#after-the-move)).

## Faster builds on a Windows worker

**Symptoms.** On a Windows worker, a Rust folder's checks take much longer than the same
commit's CI on Linux, and a new task's first check much longer than the next ones. For
Proofkin's own repository, the `claims` check (every test) can take over 20 minutes where CI
runs fmt, clippy, the tests and the claims gate in about 10.

**Cause.**

- Microsoft Defender scans each file the compiler and the linker read and write. On a Dev
  Drive it scans in performance mode, after each write; `proofkin doctor --profile worker`
  says whether the work folders are on one, and how much of the processors Defender took
  during the profile's last checks ([A worker whose builds run slow](#a-worker-whose-builds-run-slow)).
- Each task's worktree builds into a target folder of its own, so its first check compiles
  every dependency again.
- Housekeeping removes the build caches a worktree keeps for its next task once no task used
  it for 48 hours, and clears its largest build tree once its build caches pass 40 GiB, so the
  next task there builds from scratch. If the disk has room, keep them longer or let them grow
  (`proofkin agent limits --keep-idle-caches 168 --cache-cap 80GiB --profile worker`; see
  [the four limits](housekeeping.md#the-four-limits)).
- Linking: each file in `tests/` is a binary of its own, linked on every change.

Proofkin's repository already makes links smaller: debug builds and tests keep only line
tables for its own code (backtraces still name the file and line) and no debug information
for dependencies (`[profile.dev]` and `[profile.test]` in `Cargo.toml`). The machine setup
below does the rest. Do it once per machine, for the user that runs the agent, then restart
the agent so its checks start with the new environment. Measure before and after each change
([Measure a check](#measure-a-check)) and keep what makes the check faster.

### A Defender exclusion for the worktrees and caches

In an administrator PowerShell:

```powershell
$agent = "C:\Users\worker-user"    # the home folder of the user that runs the agent
Add-MpPreference -ExclusionPath "$agent\.proofkin-worktrees", "$agent\.proofkin-repos",
    "$agent\.cargo", "$agent\.rustup", "$agent\AppData\Local\Mozilla\sccache"
(Get-MpPreference).ExclusionPath    # lists them
```

With `PROOFKIN_HOME` set, exclude its folder instead of the two `.proofkin-` folders, and with
a [work folder](work-folder.md) set, exclude that. Defender no longer scans what is in these
folders: exclude only folders holding code the machine builds anyway. A managed machine's
policy may ignore local exclusions; ask its administrator, or put the folders on a Windows 11
Dev Drive, which Defender scans in performance mode: `proofkin setup work-drive --profile
worker` makes one and moves them there, and changes no exclusion ([work drive](work-drive.md)).

### sccache, shared by the machine's worktrees

```powershell
winget install --id Mozilla.sccache    # or: cargo install sccache --locked
[Environment]::SetEnvironmentVariable("RUSTC_WRAPPER", "sccache", "User")
```

Cargo then runs every compile through sccache, which keeps the compiled crates in its cache
(`%LOCALAPPDATA%\Mozilla\sccache\cache`, up to 10 GB; `SCCACHE_CACHE_SIZE` changes it). One
sccache server per user serves every worktree and agent of that user, so a new task's first
check takes its dependencies from the cache instead of compiling them. It caches
dependencies only: Cargo builds the worktree's own crate incrementally, which sccache passes
through. A hit needs the same source path, which crates from crates.io have (under
`~/.cargo/registry`) and path dependencies inside a worktree (such as `vendor/`) don't.

`sccache --show-stats` shows the cache hits; run it after two tasks' checks. With
`RUSTC_WRAPPER` set and no `sccache` on the agent's `PATH`, every build fails with
`could not execute process`: fix the `PATH` or remove the variable.

### The rust-lld linker, where it helps

The MSVC toolchain only (`rustup show active-toolchain` names a `-msvc` toolchain); keep the
GNU toolchain's default linker. `rust-lld` comes with Rust:

```powershell
[Environment]::SetEnvironmentVariable("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "rust-lld.exe", "User")
```

It links large binaries, such as a test file's, faster than Microsoft's `link.exe`; with
smaller debug information there is less to gain. It applies to every MSVC build of that
user. Set this variable rather than `RUSTFLAGS`: `RUSTFLAGS` replaces the repository's own
flags in `.cargo/config.toml` (Proofkin's link the C runtime statically) and changes every
crate's hash, so nothing already built or cached matches. Measure with and without it; to
undo, set the variable to `$null` and restart the agent.

### Measure a check

Time the folder's check in a task's worktree (under the profile's work folder, if it has one).
For Proofkin's repository, that is `claims` (`python scripts/evidence.py --no-gates`):

```powershell
cd $HOME\.proofkin-worktrees\worker\<worktree>
Remove-Item -Recurse -Force target    # cold: as in a new task's worktree
(Measure-Command { python scripts/evidence.py --no-gates | Out-Default }).TotalMinutes
Add-Content src\lib.rs "// warm"    # warm: one changed file
(Measure-Command { python scripts/evidence.py --no-gates | Out-Default }).TotalMinutes
git checkout -- src\lib.rs
```

Run nothing else on the machine meanwhile, and note its processors and memory with the
numbers. With sccache, `sccache --zero-stats` before a cold run and `sccache --show-stats`
after it show how much came from the cache. For Linux, compare with the time from the start
of `test-build` to the end of `test` in the pull request's `ci` run, not just the final
claims step. For a Windows CI comparison, add the `windows`
label to the pull request or run the [`windows` workflow](../.github/workflows/windows.yml)
manually from Actions: [How long CI takes](#how-long-ci-takes) says when it runs and how it
splits the tests in five parts. `test-windows-build` builds all the tests, and each part's
`Tests (part K of 5)` step runs a fifth of them.

Measured on one worker (16 logical processors, 64 GiB of memory; no sccache or rust-lld, other
agents' work running too), Proofkin's `claims` check through the agent's checks tool:

| Run | Before the build profiles above | With them, all 1,696 tests passing |
| --- | --- | --- |
| Cold (no `target` folder) | 1,230 s, with 6 failing tests | 1,285 s: building took 289 s, the tests the rest |
| Warm (deps built, Proofkin's own code changed) | | 1,227 s: building took 221 s; 807 s in an earlier run (building 98 s) |
| Warm (nothing changed) | | 646 s and 762 s: building took 3 to 5 s |

The tests take most of every run, and their time varies by up to a half with what else the
machine runs (630 s to 1,000 s here), so measure more than once. Change a file's content to
measure a warm build: setting its `LastWriteTime` alone rebuilt nothing here.

## How long CI takes

Every pull request, CI fix and merge waits for the slowest CI job, so CI is kept short. What
each job does to stay short (issue #1120):

- **A fast path for skills** (#4473). A pull request into `main` that changes only files under
  `.proofkin/skills/` runs `skill-tests` instead of the full CI: the tests that read those
  files, listed as `skill-tests` in the `changes` jobs of `ci.yml` and `windows.yml`, and the
  claims gate without test results. The required `test` job reports on it, and with the
  `windows` label `test-windows` does. Any other file, another base branch, a push, or a
  `changes` job that fails gets the full CI. When
  `ci_fast_path::every_test_that_reads_the_repositorys_skills…` fails, add the test it names to
  the list in both workflows.
- **A fast path for a version bump** (#4838). A release's version bump changes two lines, the
  package's own `version` in `Cargo.toml` and in `Cargo.lock`, and main runs all the tests on
  its merge commit before the tag anyway. So `scripts/ci_version_bump.py`, which the `changes`
  jobs of `ci.yml` and `windows.yml` both run, reads the diff of the merge commit under test
  from its base: all that the merge changes in `main`, not the last commit alone. They run the
  base's copy of the script, so a pull request that edits it isn't judged by its own. If the
  diff is this package's own version line in each of the two files, a pull
  request into `main` skips the tests on both systems, the image and the latency check.
  `fmt-clippy` still runs, so a lock file that doesn't match fails. The required checks, `test`
  and, with the `windows` label, `test-windows`, still run: they pass when `fmt-clippy` passed
  and the build and the test parts were skipped, and their summary says that main runs the
  skipped jobs. One more changed line in either file, such as a dependency's version, another
  file, a diff that can't be read, another base branch, or a `changes` job that fails gets the
  full CI. A push to `main` always runs everything, and the tag waits for it
  ([Releases](releases.md#the-checks-on-the-merge-commit)).
- **A build cache.** Every job that installs Rust restores the compiled dependencies with
  [Swatinem/rust-cache](https://github.com/Swatinem/rust-cache), keyed by `Cargo.lock` and
  the toolchain. Runs on `main` save it; pull requests only restore it, so the dependencies
  compile once, not on every run. A change to `Cargo.lock` or a new stable Rust starts a new
  cache. The release workflow, which runs only for tags, builds from scratch.
- **Tests in parallel processes.** CI installs
  [cargo-nextest](https://nexte.st/), and `scripts/evidence.py` runs the tests with it
  (`cargo nextest run --profile evidence`, set in `.config/nextest.toml`): each test runs in a
  process of its own, the test files in parallel, instead of one test file after another. The
  gate reads each result and time from nextest's JUnit file with the same test ids as
  `cargo test` gives, so the claims don't change. A test still running after 5 minutes is
  ended and fails under its id (`slow-timeout` in that profile), so a test that hangs shows
  instead of holding the run (#2048). Where nextest isn't installed, as on
  workers, it runs `cargo test` as before; `--cargo-test` does so anyway. Nextest doesn't run
  doctests, and Proofkin has none.
- **The slowest tests show.** The evidence report (the run's summary from `summary.md`,
  `report.md` and `report.json`'s `slowest_tests`) lists the 10 slowest tests under
  **Slowest tests**, so a
  new slow test shows in its own pull request. A test that waits should wait on paused time
  (`tokio::time::pause`) or a shorter wait the test injects, checking as much. The pull
  request tests make a refused push, and a round's call to GitHub that failed for a moment,
  wait 10 ms per second they report (`PROOFKIN_TEST_PUSH_RETRY_MS_PER_S`), not 5, 15 and
  45 s (40 s for a call), and the test of a worker run by
  hand gives it a 500 ms input-closed grace (`PROOFKIN_TEST_INPUT_CLOSED_GRACE_MS`), not 30 s.
- **One Linux build, three test runners** (#3503). `test-build` builds a nextest archive
  while `fmt-clippy` runs the gates. `test (part 1)` through `test (part 3)` run that same
  archive in parallel. The build splits the tests by `main`'s latest Linux times, longest
  first as on Windows, or by count without times. The required `test` job checks the claims
  once against all three JUnit files, publishes `evidence-report` and saves the timings
  on success on `main`. A missing file, a missing or repeated test compared with the build's
  list, or a failed, cancelled or skipped job fails the check, except for the jobs that the
  fast paths for skills and for a version bump skip. On pull
  requests and batch branches `wait-for-test` keeps a check running until `test` appears.
  The first attempt's run summary shows **Linux evidence** time from the build job's
  first step through the claims report, including transfers and waiting for runners.
  The goal is at most 20 minutes, down from 21.9 to 34.1 minutes and one timeout on 12-21.
- **A machine with room, watched** (#3190). The original `test` job's runner froze or shut down in
  the evidence step about one run in ten from 12-17: no log at all, or "The runner has
  received a shutdown signal". It began with ubuntu-26.04's image 20261214: a VM that runs out
  of memory loses its runner, with no out-of-memory line in the log
  (actions/runner-images#15179). The library's unit-test build (`proofkin` lib test) takes up
  to 10 GB while the library itself takes 6 GB, and the runner has 15.7 GB of memory and 3 GB
  of swap. `test-build` runs Cargo's default jobs: one job at a time left the build alone
  still running at 28 minutes (#3503). It keeps line tables for backtraces. It adds 16 GB of swap,
  on `/mnt` (the runner's temporary disk, so
  swapping doesn't hold up the build and the runner's log on `/`; on `/` where `/mnt` isn't a
  disk of its own), and removes the runner's toolchains it doesn't use (Android, .NET, GHC,
  CodeQL: about 25 GB), in the background. Each runner's build and test steps run in a cgroup
  (`scripts/ci_capped.sh`, its shell) capped at 13 GB of memory. If the runner can't set
  that cap the step fails before it starts the build or tests. Past the cap it swaps, and when
  memory and swap are both used up the
  kernel ends one of its processes, the test or compiler its log then names, while the runner
  keeps the memory it needs to answer GitHub. When the machine as a whole still runs short,
  [earlyoom](https://github.com/rfjakob/earlyoom) ends the biggest build or test process and
  leaves the runner's own processes alone.
  `scripts/ci_machine.py` samples the build machine every 10 s: available memory, swap, free disk,
  processes, memory and I/O stalls (`/proc/pressure`), the evidence cgroup's memory and the
  processes the kernel ended in it, and the biggest processes. The **Machine report** step
  prints the least memory and disk the job left, the most it stalled, what the cgroup used and
  any process ended for memory, and puts `machine.md` and `machine.log` in the
  `evidence-report` artifact. The script also posts its latest sample as the commit status
  `ci / machine` (always successful, so it holds nothing), every minute and every 15 s while
  memory is short or the machine stalls, so a run that still loses its runner leaves its last
  sample on the commit: `gh api repos/mcbelton/proofkin/commits/<sha>/statuses`.
- **The image only when it can change.** The `image` job builds and smoke-tests the container
  on `main` and on pull requests that change the `Dockerfile`, `.dockerignore`, `deploy/`,
  `scripts/image-smoke.sh`, `Cargo.toml`, `Cargo.lock`, `build.rs`, `.cargo/`, `vendor/` or
  `ci.yml`; for other pull requests, and for a version bump alone (#4838), it shows as
  skipped. It builds with buildx and keeps its
  layers in GitHub Actions' cache, and the Dockerfile builds the dependencies in a layer of
  their own, so they compile again only when the manifest or lock file changes.
- **The strict latency gate in a job of its own** (#2324). The `latency` job runs the chat
  memory's strict latency gate (a context built in under 150 ms at p95) and the web UI's
  strict load budget in a release build, alongside `test`, so the suite never slows them.
  Its build has a cache of its own, saved from `main`. In the test parts that p95 is report-only.
  It builds once for all its gates, and its summary has each one's time
  ([CI's strict latency gates](check-time.md#cis-strict-latency-gates), #4185).
- **The whole-page tests at two times of day, off pull requests** (#3612). `whole-page.yml`
  runs the web UI's whole-page tests at both 00:30 and 12:00 UTC, on pushes to `main`,
  nightly at 05:00 UTC and by hand, never on a pull request or a batch branch, so their CI
  takes no longer. Only the tests and their child processes see the shifted clock. The
  fixture, page and loopback test agent still start at noon UTC on 31 January 2025
  (`PROOFKIN_TEST_NOW=1738324800000`), in every run, so both must show the same cards and
  counts.
- **One run per push.** Pull requests run the Windows tests inside the `ci` run, as its
  `windows` job (a call of `windows.yml`), only when the pull request has the `windows`
  label; without it the job shows as skipped. Adding the `windows` label starts a
  **Windows tests: …** run at once; adding another label starts no Windows tests and cancels
  none in progress (GitHub still lists a run for it, named **Windows tests: …**, with its jobs
  skipped). A push cancels the Windows tests of the commit before it. The `windows` workflow
  also runs on `main`, nightly at 03:00 UTC and by hand.
- **The Windows tests built once and run in five parts, split by time** (#2059, #2883, #4336,
  #4567). Wherever
  `windows.yml` runs them, on its own or in `ci`'s call, `test-windows-build` builds them
  once, as a nextest archive, and five jobs run them at once,
  `test-windows (part 1)` to `test-windows (part 5)`, with fmt and clippy once, in
  `fmt-clippy`. The build splits the tests by the time each took in `main`'s latest run
  (`scripts/evidence.py --split 5 --archive DIR --times FILE`): the longest first, each to the part
  with the least time so far, and a new test, without a recorded time, counts the median. So
  the parts have about the same work, and how long each takes depends on how fast its runner
  is. Each part used to compile, link and list all the tests itself, within the 50-minute
  timeout of its `Tests` step: part 3 once ran out of it before its first test, twice in one run
  (#4567). Now the build, the list and the upload each have a time limit of their own in
  `test-windows-build`, a slow one is named in the failure, and a part only unpacks the archive
  and runs its share (`--partition time:K/5 --archive DIR`). A part starts later than it did, as
  it waits for the build. The build compiles the library's unit tests first, on their own, as
  their compiler takes the most memory: with 4 Cargo jobs on a Windows worker that took the
  build's peak from 26 GiB of committed memory to 17 GiB. Five parts, not three: the three parts of one run took 28.8 to 48.2
  minutes, close to that timeout. The run's summary has a **Time of each part**
  table, on pull requests too: how long each part's `Tests` step took, unpacking included, and
  how much of its timeout that is, or `not recorded` for a part whose tests never started. On
  `main`, a **Close to the timeout** line below it names the slowest part when it took over 80%
  of its timeout (40 minutes): time to add a part or make the slowest tests faster. The build
  lists the tests (`cargo nextest list`) and writes each part a copy of `.config/nextest.toml`
  whose `default-filter` names its own. It also adds the debug information (`.pdb` file) of the
  one test binary that checks a backtrace's file and line, which nextest's archive leaves out:
  all of them together take 10 GiB, so in a part other tests' backtraces have no lines (a
  panic's message still names its own). `test-windows` saves every test's time from the parts' JUnit files (`--save-times`)
  and uploads them as `windows-test-times`; on `main`, `save-test-times` keeps them in the
  Actions cache, and `test-windows-times` restores the latest of them at the next run's start
  and hands them to the build. Pull requests and batch branches read `main`'s
  times but never save their own. Until a run on `main` has saved them, or when the cache
  can't be read, the parts split the tests by name (`count:K/5`). A push to a pull request or
  batch branch cancels the older run's `test-windows-times`, and that run's build and parts then
  don't start: started after the newer run's, they would cancel them. Then its `test-windows`
  job checks the claims on every part's JUnit files (`--test-output` once for each), with
  fmt and clippy's results as its gates (`--gate`), and keeps the report, summary and
  `evidence-report-windows` artifact the one job had. It is the one required check: it runs
  whatever the build, the parts and `fmt-clippy` ended with, and passes only when all of them
  passed. It fails naming any test that failed in any part, and when a part left
  no results or a job it needs failed, was cancelled or was skipped, so it is never skipped
  for a part that didn't finish. Only the fast paths for skills and for a version bump let it
  pass with the build and the parts skipped. It runs on pushes to
  `main`, on the merge queue's `proofkin/queue/**` batch branches, nightly, by hand, and on
  pull requests labeled `windows`. `report-failure` and `close-failure-issue` follow it, and
  the boss waits for every part and then for `test-windows` before it merges a pull request
  its step labeled `windows` ([the checks a label starts](pull-request-steps.md#labeled-checks)). On a
  pull request and on a merge-queue batch branch, `wait-for-test-windows` keeps a check of the
  run in progress until `test-windows` starts, as GitHub adds that check run only once every
  part finished: a boss
  on an earlier release, or a merge that reads only the head's checks, never finds them all
  passed in between. In a trial (run 48718290308), each half's tests took 345 to 395 s
  against 894 s for all of them in one job, and each half's evidence step ended 10 to 12
  minutes sooner. More tests at once on one runner gained about 10%, for slower tests.
- **The UX check in shards** (#2883). `ux.yml` runs its tests in shards at once, `ux-shard (1)`,
  `ux-shard (2)` and so on, each on a runner of its own, as many as the one shard list in its
  matrix (Playwright's `--shard`): change that list to change the count. Each shard uploads a
  blob report, and the `ux` job, named as the one job that ran them all before, merges them
  into the `ux-report` and `ux-summary` artifacts and the job's summary, and fails unless every
  shard passed. It runs on every event the workflow runs on (pushes to `main` and to
  merge-queue batch branches, UI pull requests, nightly and by hand), so branch protection, the
  merge queue and a release still wait for `ux`. On a pull request and on a batch branch,
  `wait-for-ux` keeps a check of the run in progress until `ux` is on it, as
  `wait-for-test-windows` does. The one job took 35 to 43 minutes (12-16).

Before, measured on CI run 47608108023 for #1108 (2026-12-05), with no cache:

| Job | Before | Target with a warm cache |
| --- | --- | --- |
| Linux `test` job | 11 min; its evidence step 660 s: `clippy` 2 min 29 s, the test build 4 min 10 s, 1,770 tests in 31 binaries one after another 4 min 12 s | under 6 min |
| `image` job | 442 s, on every pull request | skipped for a change to Rust code alone; cached layers on the others |
| Windows tests | 25 min or more | under 15 min |

The slowest test binaries then: `pull_reviews` 77.5 s (49 tests; one test waited 65 s for a
push's retries), `agents` 38.5 s, `ui` 32.3 s, `workers` 31.1 s (11 tests; one waited 31 s) and
the library 26.3 s (1,001 tests).

After: the numbers of this change's pull request run with a warm cache are in its
description; the **Slowest tests** table of any run's evidence report shows where the test
time goes now. To compare a run, open its `ci` run in Actions: each job's time is on the
run's summary page.

### When CI fails on main

The `windows` workflow's `report-failure` job, which follows `test-windows`, opens or updates
the **Windows CI is failing on main** issue for failed runs on `main` or on the schedule, and
lists their failing tests when `test-windows` left its evidence report
(`evidence-report-windows`). Its `close-failure-issue` job, which follows `test-windows` too,
comments on the issue with links to the next run that passes on `main` (a push, the nightly
run or one by hand) and its commit, and closes it; runs for pull requests and on other
branches leave it open. A pass on a commit that is no longer `main`'s head, as when runs on
consecutive commits finish out of order, only comments, naming main's head, and leaves it open.
The `ci` workflow does the same for its Linux tests and image with **CI is failing on main**,
`ux.yml` with **UX check is failing on main**, and `whole-page.yml` with **Whole-page clock
check is failing on main**. All four issues open labeled `P0`. On
`main`, each also reports a job GitHub cancelled after it ran past its time limit (a lost
runner): the issue gets a line `` Job `test` was cancelled after running past its time limit in
attempt 1. `` and then `GitHub kept its log: yes` or `no`, and `No other job failed.` when none
did. `scripts/ci_cancelled.py` tells these jobs apart by the annotation GitHub adds to them
("exceeded the maximum execution time"). A job a person cancelled is not reported. [Fix main
first](fix-main-first.md#a-job-github-cancelled) re-runs such a job once: if no other job
failed and it passes, the issue closes with no `flaky` label and no plan, and a plan is drafted
only if the re-run fails too (#3120). If the script can't read the run's jobs, their
annotations or, after 3 tries, whether GitHub kept a log, the issue names no such job, and
when no other job failed `report-failure` fails rather than guess.

A step that GitHub stopped at the step's own time limit (`timeout-minutes`) fails its job
instead of cancelling it. All four issues name such a step on a line of its own (#4336):

```text
Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069
```

The count is for a part of the Linux or Windows tests, from the log the part uploads after a
timeout too. When that log shows that no test had started, the line ends with `, before any test
started` instead; for another step, or a part whose log was lost, it ends after the minutes. Tests
known to have failed are listed below it, with those the stopped part's log names.
`scripts/evidence.py --what-failed` writes these lines from GitHub's annotation on the job
("The action '…' has timed out after 50 minutes"). If it can't read the annotations, the run's
log has a warning and the issue lists only the failing tests.

## Commits the boss adds to a pull request

The boss's maintenance rounds push commits to a pull request's branch. Like the task's own
commits, they are authored and committed by the folder owner's GitHub account (its verified,
public or noreply email), never as `proofkin <proofkin@localhost>`. They are signed when the
owner's git signs commits, and they end with `Co-authored-by:` and `AI-Model:` trailers that
name the AI agent and model that made the change (see
[Pull request steps](pull-request-steps.md)).
Their subjects:

| Subject | Round |
| --- | --- |
| `Fix CI: <check>` | A CI fix |
| `Address review comments` | A review round |
| `Merge <base> into <branch>` | A conflict update, a merge queue update (main moved since the pull request's CI ran), a CI fix or review round on a head behind its base, or the base taken right before a push ([below](#each-push-takes-the-latest-base)) |
| `Fix the merge of <base> into <branch>` | A conflict or merge queue update whose merge failed its checks because of the merge: the fix on top of the merge. A check that fails at the base too gets none ([below](#what-an-update-round-checks)) |

List them:

```powershell
git fetch origin
git log --format="%h %an %G? %s" origin/main..origin/<branch>   # %G?: G for a good signature
gh pr view <number> --json commits --jq ".commits[] | .oid[0:7] + \" \" + .messageHeadline"
```

Each round also comments on the pull request: `Fixed CI: `test`. Changed files: ...`,
with the model's `Reason:`, or `CI needs a person: ...`. A round that waits for GitHub
comments only once it ends, and its later try pushes the commit an earlier try made and
checked, unless the head moved meanwhile (see
[When GitHub fails during a round](#when-github-fails-during-a-round)).

### Each push takes the latest base

Issues [#2804](https://github.com/mcbelton/proofkin/issues/2804) and
[#2973](https://github.com/mcbelton/proofkin/issues/2973). The agent merges the
pull request's latest base into its branch right before each push, so a head isn't already
behind when CI first runs on it and the merge queue needn't update it again. This covers the
push that opens the pull request, and the push of each review round, CI fix and conflict
update, however long the wait or the round before it took:

- **Its own base.** It fetches the pull request's base branch, whatever it is (`main`,
  `master` or another), and merges it in if the head lacks any of it. It never rebases and
  never force-pushes, so review threads keep their place and signed commits and proof notes
  stay valid. The commit is `Merge <base> into <branch>`.
- **A conflicting base is resolved in the same round.** When the base that moved conflicts with
  what a review, CI-fix or conflict round is about to push, the round resolves the conflict
  with its model, under the same scope rules and checks as a conflict round, and pushes once,
  so CI runs once. If the model can't resolve it, the scope rule refuses it or the checks
  fail, the push leaves the base out and the round's comment says why; the step's conflict
  round follows. The step that opens a pull request still leaves a conflicting base to its
  conflict round, and a lessons repair's round leaves it to the boss.
- **The merged result is checked.** The step's own `verify=` checks (such as fmt and clippy)
  run on it again. If they fail, or change a tracked file (as a formatter does), the round
  pushes what it had checked, without the base, and says why it didn't take it.
- **A failing base isn't taken.** The agent doesn't merge a base commit whose CI failed, such
  as a red `main` during [Fix main first](fix-main-first.md): the push keeps the base the pull
  request has, and its comment says which commit it left out and why. A base commit whose CI
  hasn't finished, or can't be read, is taken.
- **The comment names the base.** The comment of each push names the base commit it merged in
  (`Merged main at 1a2b3c4 right before the push.`), or the one it left out.

### What an update round checks

Issue [#2849](https://github.com/mcbelton/proofkin/issues/2849). An update round that merges
the base into the branch cleanly, as the boss's merge queue asked, checks the merge with the
step's own `verify=` checks, such as `verify=fmt,clippy,changed`, and leaves the rest, the
whole suite and the folder's pull request checks included, to the pull request's CI, as a CI
fix does: it runs the failing tests CI named, not the whole suite. It leaves a whole-suite
check of the step's own, such as `test`, to that CI only where that CI runs the folder's
tests; otherwise it runs it on the merge, as the signed work did. A round that resolves
conflicts checks its resolution as before, with the folder's lint checks and pull request
checks.

A check that fails after a clean merge counts as the merge's only if it doesn't fail at the
base too. The round runs it at the base, on the same worker, as a CI fix does to check whether
a test fails without the change:

- **It passes at the base:** the merge broke it, and the fix commit follows
  (`Fix the merge of <base> into <branch>`).
- **It fails at the base too:** the failure is the worker's own, such as its git settings,
  its environment variables or the devices it detects. The round says so, pushes no fix and
  changes nothing in the pull request for it; CI decides.

The round's summary says which checks ran where (on the worker, at the base, left to CI),
and never says it left a check to CI that it ran.

### What a CI fix may change

A CI fix is told to fix the cause of the failed check, change nothing else, and never
skip, weaken or delete a test. It sees the failed check's log, or an excerpt of it, and can
search the whole log and the text files of the run's small artifacts, which its round saves in
its worktree; it has no `gh` or GitHub credentials to read more
([what a CI-fix round shows its model](ci-fix-logs.md)). Where the pull request's CI runs its
checks, it is also told to run the checks and, by name, only the tests it adds or changes, and
to leave to that CI a test that fails only in a parallel run on the worker but passes alone,
noting it in its reply instead of changing unrelated tests for it (see
**Which tests a review round or CI fix runs** in
[Pull request steps](pull-request-steps.md)).
When CI's claims gate alone failed, the round is a fix of the claims: it is told to fix the
claims files, and to change source or tests only when a test a claim cites is really missing
([a failure of the claims gate alone](ci-fix-logs.md#a-failure-of-the-claims-gate-alone)).
Expected changes:

- lint and format fixes;
- a test corrected to match the design, when the test was wrong;
- in a fix of the claims, a claim that cites a test by the id the claims gate knows it by, a
  new id for a claim that shared one, or a claim for a test no claim named.

Look closer at:

- removed or loosened assertions;
- `#[ignore]`, skipped or deleted tests;
- new `#[allow(...)]` or lint exceptions;
- any change in behaviour, rather than in the test or the lint;
- in a fix of the claims, a deleted claim, or any change outside the claims files.

Show a fix with `git show <commit>`. If it weakened a test, revert the commit and fix the
cause.

### Check a merge of main

A conflict update's merge commit has the pull request's head as its first parent and
`main` as its second. To see what the merge adds on top of `main`:

```powershell
git diff <merge>^2 <merge>
```

This should be the pull request's own change. A line from `main` shown as removed means the
merge dropped it. `git diff <merge>^1 <merge>` shows what came from `main`.

Also look for semantic conflicts, which merge without a textual conflict but break:

- a struct literal in one side's code, missing a field the other side added;
- two sides each adding a claim with the same ID to the claims file;
- a function one side renamed or removed, still called by new code from the other.

CI catches most of these; a review catches the rest.

## When GitHub fails during a round

Once its model's work passed its checks, a review round or CI fix calls GitHub: it reads the
pull request and its review threads again, pushes the work, replies to and resolves the
threads, and comments on the pull request. When GitHub, or the network to it, fails for a
moment, the round tries again by itself instead of asking a person (#1588).

- **Failures that pass in a moment.** A TLS handshake timeout, a connection reset or refused,
  another timeout, a host name that doesn't resolve, HTTP 502, 503 or 504, or a secondary rate
  limit, in the words of git or the GitHub CLI.
- **Again within a minute.** The round makes the call again up to three more times, after 5,
  15 and 40 seconds, and its card says so (`a call to GitHub failed (TLS handshake timeout);
  trying again in 5 s`). A push tries again by itself, after 5, 15 and 45 seconds (`GitHub
  refused the push (TLS handshake timeout); trying again in 5 s`). A reply or comment is sent
  again only when GitHub surely didn't get it: the TLS handshake timed out, the connection was
  refused, the host name didn't resolve, or a secondary rate limit refused it. After a server
  error, a reset or another timeout, GitHub may have posted it, so a reply waits for the
  round's next try instead. A comment the round still couldn't post is noted in its report on
  the card (`couldn't comment on GitHub: ...`).
- **Then it waits for GitHub.** If the call or the push still fails, or another of the round's
  calls to GitHub fails for a moment (a fetch, say), the round's try stops. The round is tried
  again after 10 minutes, then after 30 more, as after a machine stop (`waiting for GitHub:
  trying again at 14:05 UTC: the last try's call to GitHub kept failing: ...`); it has three
  tries in all, shared with machine stops. A try that stops so doesn't comment on the pull
  request or use one of its rounds, so its review threads aren't marked as tried: the next try
  takes them up.
- **Checked work is kept.** A try that stops after its model's work passed its checks keeps
  that work: its commit, and its reply to each thread. The next try goes on with it without
  running the model again (`review round (review rounds 1 of 3, CI fixes 0 of 2): going on with its last try's checked work,
  without running the model again`): it pushes the commit unless GitHub has it, then replies to
  and resolves only the threads it hasn't. It reads each thread first, so a reply GitHub took,
  though its answer was lost, isn't posted twice, and a thread it replied to but couldn't
  resolve stays open if someone answered the reply meanwhile. The agent keeps the work in
  memory: if it restarts while the round waits, the round starts over with its model.
- **If the head moved meanwhile.** A review round that hadn't pushed or replied drops its kept
  work, and its model works again on the new head. One that had goes on only while the head
  still has the commit it pushed (without one, the head it read), and otherwise asks a person
  (`the pull request's head no longer has ...`). A head that is the round's own commit shows
  that GitHub took the push, though its answer was lost: the round goes on. A CI fix drops its
  kept fix: a check that fails on the new head gets a new fix. So does a CI fix whose next try
  finds GitHub reporting another failed check first: the model fixes that one.
- **When the tries run out.** If GitHub fails the third try too, the step asks a person and says
  it was GitHub's connection, on the card and in the round's comment (`review comments need a
  person: GitHub's connection kept failing (TLS handshake timeout): ...`, or ``CI needs a
  person: `test`: GitHub's connection kept failing (TLS handshake timeout)``). The round doesn't
  count as one of the pull request's rounds or mark its threads as tried, unless it pushed its
  fix or replied to a thread first: then it counts, and its comment names any commit it pushed.
  If the push was what failed, its checked work stays (`Kept for a later push: commit
  1a2b3c4 and its reply.`); otherwise it is dropped. Once GitHub answers again, **Try
  another round** pushes work that stayed without running the model again, and otherwise retries
  a CI fix regardless of reviews left. **Address review comments** can retry open threads.
- **A person at once.** The round doesn't wait on what waiting doesn't mend: a sign-in or
  permission GitHub refused, an enterprise policy, review threads Proofkin can't read, or a
  person's thread it declined when it fixed none. Nor on HTTP 500, or a push GitHub refuses
  without a reason (`(failed)`): the push tries again after them, but only within its own
  tries. As before, a model that failed or whose work failed its checks, or a head or threads
  that changed while the round worked, end it too: the model and its checks don't call GitHub,
  so their failure doesn't wait for GitHub, even in the words of a connection that failed. The
  step then asks a person. The round counts as one of the pull request's rounds, and a review
  round's comment marks its threads as tried, so no later round takes them up by itself: fix
  what it names, then use **Address review comments** for open threads. A round that failed
  only at its push does neither ([more](#when-a-push-fails)).

## When a push fails

A review round or CI fix whose checks passed can still fail at its push. A push GitHub
refuses with a 401 (`github.com refused the token (401): …`) or a 403 (`Write access to
repository not granted`) doesn't wait for GitHub's connection: waiting doesn't mend it.

- **One more push.** The round pushes its commit again with a fresh token.
- **Then it keeps its work.** If that push fails too, the step says the push failed, on the
  card and in the round's comment. The round keeps its commit and doesn't count as one of
  the pull request's rounds, and a review round doesn't mark its threads as tried, as for a
  failure of GitHub's connection (above). Its card offers **Try another round**, which pushes
  the same commit without running the model again. If the branch moved, the pull request got
  another base, the agent restarted or the clone lost the commit, an ordinary round runs and says
  why ([more](pull-request-steps.md#a-failed-push)).
- **A commit GitHub refuses for what is in it** isn't pushed again: a secret (`GH013`), a file
  over the size limit, a workflow file with a token that lacks the `workflow` scope, or a reason
  Proofkin can't tell. **Try another round** then runs the model again, with GitHub's refusal in
  its prompt. If the change needs a workflow file, give the token that scope first
  (`gh auth refresh --scopes workflow`).
- **What to do.** Check the account's sign-in (`gh auth status` on the worker, `gh auth login`
  to sign in again) and its write access to the repository (`proofkin doctor --profile
  <profile>`), then press **Try another round**.
- **Credential helpers.** The agent's own git calls (push, fetch and fast-forward) send the
  account's token and use no credential helper and no prompt: `credential.helper` is empty
  and `GCM_INTERACTIVE=never`. In earlier releases, a machine's helper, such as Git
  Credential Manager on Git for Windows, added its own stored credentials as a second
  Authorization header when GitHub answered 401, and GitHub refused that with `Duplicate
  header: "Authorization"` (HTTP 400), which hid the refused token. Plugin clones and a
  model's commands keep their own settings.

## A flaky test a card names

When a pull request's CI fails on a test the pull request didn't touch, the step re-runs the
failed jobs once before any CI fix, with no model ([when](pull-request-steps.md#unrelated-failures)).
If the re-run passes, the card, a comment on the pull request and the feed name the test as
flaky, with both runs, and no CI fix is spent.

- **File it.** The step doesn't: open an issue for the test, or add it to the `Failing tests`
  of an open `flaky` issue, and link both runs from the comment, the failed one and the one
  that passed. A test the card names twice on different pull requests is worth a fix. Once
  a `flaky` issue lists it, or the repository's [plan
  conventions](plan-conventions.md#known-flaky-tests) do, it is a [known
  flake](pull-request-steps.md#known-flakes) and later pull requests re-run it by that rule.
- **Nothing else to do** for the pull request: its checks passed on the re-run.
- **If the re-run failed too,** the CI fix starts with both logs, and the card shows the fix
  as usual.

### Why a failure went to the model without a re-run

The re-run happens only when every condition holds, and in any doubt the failure goes to the
CI fix, as before. Check these, in the failed job's log and on main's runs:

- A failed test failed on main's latest finished run too, or that run's evidence reports don't
  say how it went, as for a test that no claim names: it isn't known to pass on main.
- Main's latest finished run was cancelled: re-run it, or wait for the next one.
- The pull request changes the test's own file.
- The pull request changes a file the test's file or its crate module depends on, or one that
  affects every test, such as `Cargo.lock`. That holds for a test that timed out too, except for
  files that the crate's code only mentions and files under `ui/` that it only embeds.
- The pull request changes another crate of the repository, such as a vendored one, which the
  test's crate may be built with. That holds for a test that timed out too.
- The failure names no test, or something else failed in the job too, such as a build.
- GitHub gave no log of the job or only part of it, didn't list all jobs of the failed run, or
  main's run has no evidence report.
- The test didn't time out, and what it depends on can't be told, as when its code or its module
  reads a file whose path is computed or held in a variable, or starts a script, or when the
  package's `Cargo.toml` can't be read or doesn't tell its targets.
- The job ran on macOS: main's evidence reports don't tell its results there from Linux's.
- The labels of the job's runner name no system, as `[self-hosted, build-01]`: add `windows` or
  `linux` to them.
- The head's one re-run was already used, by this rule or as [a known flake's
  re-run](pull-request-steps.md#known-flakes).

If the cause is a flaky test anyway, re-run the job on GitHub, or add the test to a `flaky`
issue so that the known-flake rule applies.

## When a round's model times out

A Copilot model run in a review round, CI fix or conflict update stops at its 60-minute limit
of awake time. The round keeps what that run changed rather than starting over (#1677):

- **With attempts left, it goes on in the same folder.** The round's next attempt runs in the
  same worktree, on the files as the last run left them. Its model is told why the last run
  stopped, which files it changed (`git diff --stat`), the checks it ran with `run_check` and
  its last notes, and goes on from that work. The step's card says how far the last run got:
  ``review round (review rounds 1 of 3, CI fixes 0 of 2) · attempt 2 of 2: the model is addressing pull request review
  comments, going on from its last run's 14 changed files (it timed out after 60 minutes)``. A
  conflict update says `going on from where its last run stopped (it timed out after 60
  minutes)`, and a review round or CI fix whose run changed nothing `after its last run timed
  out after 60 minutes, having changed nothing`. The round spends that attempt, but not one of
  the pull request's rounds.
- **On its last attempt, a review round or CI fix hands its work to its next try.** The try
  stops as after a machine stop, and the round is tried again after 10 minutes, then after 30
  more, within the three tries machine stops share. It hands what it changed and hadn't
  committed to that try, as a
  [moved round](#moving-a-step-to-another-peer) hands it to another peer (#1600): build and
  tool caches stay out, and the changes may be at most 4 MB. The card says so: `trying again
  at 14:05 UTC: the last try stopped for the machine: the model timed out after 60 minutes;
  the next try goes on from its 14 changed files`. The next try applies the changes in its
  worktree before its model runs, its card saying `review round (review rounds 1 of 3, CI fixes 0 of 2): applied what its last
  try changed and hadn't committed when the model timed out after 60 minutes; its model goes
  on from them`, and its model goes on from them, told so. The round's report on the pull
  request says *It went on with the work its last try kept when the model timed out after 60
  minutes.* The same holds when the model's task reaches the agent's own time limit, and when
  its model session [stopped answering](#a-running-step-with-no-activity).
- **It starts over** when the run changed nothing (`…, having changed nothing; the next try
  starts over`), for a conflict update on its last attempt (`…; the next try starts over`),
  when the changes don't apply (`couldn't apply what its last try changed and hadn't committed
  (<why>), so the round starts over`), when the pull request's head moved meanwhile or the CI
  fix is for another check, and when the agent restarted while the round waited: it keeps the
  work in memory.
- **A move meanwhile** hands the kept work to the peer the step moves to instead, which goes
  on from it the same way.

If a round keeps timing out, split what its review threads or its failed check ask for into a
follow-up issue, or move the step to a faster peer.

### When a round reaches its time limit

A round's model may run for 90 minutes in one try, over all of the try's attempts (#4664,
[what counts](pull-request-steps.md#round-time-limit)). That is a limit of the round, besides
the 60 minutes of one Copilot run above. At the limit the try ends, whatever attempts it has
left, and the card and the feed say what it did:

- ``the round reached its time limit after 90 minutes, having changed `src/a.rs`; the next try goes on from its 1 changed file``:
  the round's own limit.
- `the round neared the end of its step's time limit after 35 minutes, having changed …`: the
  step had less than that left of its `timeout=`, so the round ended just before it. If the
  timeout then cancels the step, its error ends with `Its last round neared the end of its
  step's time limit after 35 minutes, …`.

The next try starts as after a model that timed out on its last attempt: a review round or CI
fix goes on from its edits, and a conflict update, or a round that had changed nothing, starts
over. After three stopped tries the step asks a person.

## A running step with no activity

A step can say `attempt 1 of 3: the model is working` for hours when its model session froze,
as after its machine hibernated: the card shows no new tool calls or notes, and its peer's
upgrade and the plan's later steps wait for it (*waiting to upgrade to v0.56.42: step fix of
plan 4477 runs on it*) ([more](plans.md#plan-silent-model)).

**What Proofkin does by itself:**

- A peer that slept probes its running model sessions, of any provider, when it wakes. One that
  doesn't answer within 30 seconds starts over from the work it left, using none of the step's
  tries, once per attempt. A second freeze in the same attempt uses one.
- A Copilot model silent for 25 minutes ends its attempt and the next starts, the card saying
  `no activity for 25 min: the model session stopped answering; attempt 2 of 3 starts`. It
  counts as a try, and on the last one the step fails with that reason; a pull request's round
  waits for its [next try](#when-a-rounds-model-times-out) instead. A tool call in flight
  isn't silence: with a timeout of its own (`run_check`), silence counts from that timeout
  plus 20 minutes, and a call with none, such as a long build or test command, is never cut
  short for it. Only the step's `timeout=` ends it. Claude and Codex report no events, so only
  the probe and the `timeout=` end theirs.
- A Copilot CLI that answers nothing for a minute before the model started ends the attempt
  too, which counts as a try, and the next one gets a new CLI.
- The step's timeout counts from its task's first start on its peer, without the time the
  peer's machine slept. A restart of the boss or a start over after a failed probe doesn't
  reset it; a restart or a move you ask for does, and so does a restart of the boss whose peer
  restarted too and lost the task.

**What to do:**

- Wait, if the step is inside a long build or test command: it has no activity but works.
- **Restart attempt** on the step's card appears after 10 minutes without activity. It runs
  the attempt again on the same peer from the start, dropping what it hadn't committed. Use
  it when the peer is fine and only the model session froze.
- **Move to…** when the peer itself is the problem, such as a machine that stays unreachable
  or slow ([more](#moving-a-step-to-another-peer)).

## A peer's GitHub warning

A serving agent asks GitHub about each of its shared folders' linked repositories with its
own account: whether the account can push there, and whether single sign-on, an IP allow
list, conditional access or the enterprise boundary refuses it. It asks at start, within a
minute of a folder being linked or shared, and every hour, and tells its peers. The boss's
**Peers** list shows a warning chip on the peer for each folder whose check failed, saying what
GitHub answered ([GitHub policies](internet-p2p.md#enterprise-networks-and-github-policies)). A
chip that gives a time failed for a moment, and its agent checks again by itself; one without a
time waits for a person (#1600):

| The chip says | Why | What to do |
| --- | --- | --- |
| `app: GitHub answered: … TLS handshake timeout; checking again at 9:30 PM` (`checking again now` once that time has passed) | GitHub, or the network to it, failed for a moment, as a round's calls can ([above](#when-github-fails-during-a-round)): a TLS handshake or other timeout, no answer, a connection reset or refused, a host name that didn't resolve, HTTP 502, 503 or 504, or a secondary rate limit. The peer's agent asks GitHub again three minutes later, or as soon as it connects with a peer if that is sooner (the network may be back), until the check passes; a try that fails again gives the next time. The note under the chips says so (*GitHub, or the network to it, failed for a moment: its agent checks again by itself.*). | Nothing: `proofkin doctor` isn't needed, and the chip goes once the check passes. If it keeps failing, check that machine's network and [GitHub's status](https://www.githubstatus.com). |
| A refusal, with no time: `app: GitHub refused mona's token: sign in again (…)`, `app: mona can only read acme/app: …`, `app: mona can't see acme/app on github.com: …`, or a policy's (`app: GitHub refused: the acme organization requires SAML single sign-on, …`) | GitHub refused a sign-in or a permission, or one of its policies refused the account. Waiting doesn't mend these, so the agent asks again only at its hourly check. The peer's pushes and pull requests in that folder fail until it is fixed, and the note under the chips says to run doctor, naming only these folders when both kinds show (*Its pushes and pull requests in app fail until this is fixed. On its machine, proofkin doctor --profile <its profile> checks again.*). | On the peer's machine, run `proofkin doctor --profile <its profile>`: its `github app` line says what GitHub refused and what to do. Once that is fixed, the chip goes at the agent's next hourly check; restart the agent to check at once. |

The time comes from the peer's clock, so a peer whose clock is off shows it shifted. A peer on
an older release gives no time: it asks GitHub again only every hour, and its chips ask for
`proofkin doctor` whatever failed. Upgrade it.

## A peer whose provider refuses the model

A worker's provider can refuse the model a step asks for when its session starts, before the
model does any work: Copilot says `Model "claude-opus-5.5" is not available` when it creates
the session, or the task fails at once with `400 The requested model is not supported`. This
happens when the account behind the peer lost the model (its sign-in or its Copilot plan
changed), even while the peer's model list still offers it. The worker sends this back as a
refusal of the model, not as a failure, and the boss (#1963):

- counts it as neither one of the step's attempts nor the model's failure, so even a step with
  one attempt doesn't fail;
- keeps the peer as unable to run that model for 30 minutes
  (`proofkin plans model-refusal <minutes> --profile boss` changes it): a squad or `#any` step
  goes at once to a member that can run it, a step pinned with `or #squad` to its squad, and
  one pinned without waits for its peer, saying why, and goes there again when the 30 minutes
  end. With no member that can run the model, a squad step waits too, rather than fail or go
  back and forth. Automatic resumes place steps by the same rules;
- skips a member whose model list lacks the model or is empty, but not one whose list it never
  read;
- asks the peer to list its models again, so a stale list is corrected;
- keeps a warning on the peer until it runs that model again: its **Peers** card says
  `· Copilot refused claude-opus-5.5`, and its **Details** say since when, in the provider's
  words, what to check and until when placement skips it (`model_warnings` in
  `GET /api/state`). While placement skips it, the card of a squad step that needs the model
  names it (`skipped w1: Copilot refused claude-opus-5.5 at 09:05`), and a step pinned to it
  says why it waits, when its progress doesn't say so already.

A failure once the model has worked, such as a model call that times out, stays an ordinary
failure.

| Message | Cause | What to do |
| --- | --- | --- |
| `moved here: w1: Copilot refused claude-opus-5.5 at 09:05` | The step's member refused its model when the session started; the step moved to another member. | Nothing for the step. Check w1 (below). |
| `on w2: w1 skipped: Copilot refused claude-opus-5.5 at 09:05` | Placement left out w1 for the 30 minutes after its refusal. | As above. |
| `w1 skipped: its Copilot model list is empty`, `w1 skipped: its Copilot model list doesn't offer claude-opus-5.5` | w1's Copilot account offers no model, or not that one, as it last listed them. | Check w1's sign-in and plan, or change the step's `model=`. |
| `waiting: Copilot refused claude-opus-5.5 at 09:05 on w1: "…"; it goes to w1 again at 09:35, or move it (Move to…)` | The step is pinned to w1, which refused its model. | Fix w1's Copilot, or [move the step](#moving-a-step-to-another-peer). |
| `waiting for a member of #qa that can run claude-opus-5.5: …` | No member of the squad can run the model now. | Fix a member's Copilot, add a member that can run the model, or change the step's `model=`. |

On the peer's machine, check:

- its sign-in: `proofkin auth status --profile <its profile>`;
- its Copilot plan: that the account it signs in with still includes the model (an
  organization's policy can turn a model off);
- the models it offers: `proofkin models list --profile <its profile>` lists what the
  account may use. If the model isn't there, sign in with an account that has it, or change
  the step's `model=`.

Pause the peer meanwhile if other work keeps going to it (**Availability** on its row, or
`POST /api/peers/{id}/control` with `paused`).

The warning clears once the peer runs that model for the boss, in any task of the boss's:
for example when a step goes there after the wait ends, or a task you send it asks for that
model. Running another model leaves it. The boss keeps refusals only while it runs, so restarting it clears them
too. Once the wait ends, placement sends the peer steps that need the model again, even
while its warning stays; changing `proofkin plans model-refusal` also changes the wait of
refusals already kept.

## Copilot task failed: authorization error

A Copilot step or task fails with `Copilot task failed: Authorization error. Your credentials
may be expired or invalid.` The Copilot account behind the agent's profile is signed in through
the GitHub CLI (`proofkin auth login copilot --gh-user`), and gh's sign-in no longer works.

The agent has already tried again by the time this shows: it reads the token from gh each time
it uses it and, on an authorization error, starts its Copilot again from a token read fresh
([Tokens the agent reads from gh](accounts-and-profiles.md#tokens-the-agent-reads-from-gh)).
So the sign-in itself needs renewing.

On the machine of the agent that failed, sign in that account again:

```powershell
gh auth login --hostname <host>    # the account the profile uses; check with gh auth status
```

No agent restart is needed: the next task reads the new sign-in. `proofkin auth status
--profile <profile>` shows the account the profile uses.

An agent on an earlier release reads the token only when it starts its Copilot, and keeps it for
every run after. With gh 2.108, which signs in with tokens that last 8 hours by default, its
Copilot then fails about 8 hours after the agent started, and signing in again changes nothing
until the agent restarts. Until you upgrade it, sign in with
`gh auth login --no-expiring`, or run `gh config set expiring_credentials disabled` first and
then sign in, and restart the agent. A machine whose sign-ins don't expire isn't affected.

## A peer whose provider sign-in fails

A provider's sign-in on a worker's machine can expire or be revoked. Its tasks then fail at once,
whatever their model: with Copilot, `Copilot task failed: Authorization error. Your credentials
may be expired or invalid. (Request ID: …)`. The boss reads this from the failed task's error, so
the worker can be on any release
([#4476](https://github.com/mcbelton/proofkin/issues/4476)). It recognizes these errors of the
task's own provider:

- Copilot: the message above, and `Copilot rejected this profile's token: …`;
- Claude: `Not logged in · Please run /login`, the same with `Invalid API key` or `OAuth token
  revoked`, and `Failed to authenticate. API Error: 401 …`;
- Codex: `401 Unauthorized`, `unexpected status 401 Unauthorized…`, `exceeded retry limit, last
  status: 401 Unauthorized` and `Your access token could not be refreshed…`;
- any of them: `<provider> is not signed in for profile '<p>'; run: proofkin auth login …`.

The same words in a model's answer, a tool's output or a check's log, and a sign-in to GitHub, git
or an MCP server that fails, stay ordinary failures. The boss doesn't read a team's or a check's
task for this. The worker of a pull request step reads it itself and tells the boss, so that worker
must be on v0.56.44 or later:
[a round whose sign-in fails](pull-request-steps.md#round-sign-in-failed) moves to another member
and costs nothing.

When a sign-in fails, the boss:

- counts it as none of the step's attempts. A squad or `#any` step goes to another member, with the
  work it had done if the peer signed it, and never back to a peer with the warning (two peers on
  one machine can share the expired sign-in). A step pinned with `or #squad` goes to its squad, and
  one pinned without waits. A task you sent to a squad yourself goes to another member too, and
  starts over there;
- skips the peer for that provider, whatever the model. Its other providers still get work, and a
  task or step sent to it by name still goes there. With a warning on every peer that could take a
  task, **Auto** sends it to none and says where to sign in;
- warns in the feed, once, and in `sign_in_warnings` on the peer in `GET /api/state` (the
  `provider`, `since_ms`, the `command` that signs in again, the `text`, and `falls_back`, true
  while the peer still gets that provider's work, as below), without the provider's raw error or
  request ID. The peer's **Peers** card says
  `· Copilot sign-in failed at 22:02`, and its **Details** give the command, beside any model the
  peer refused.

From v0.56.44, the worker doesn't try such a task again itself, whatever `attempts` it has left,
and doesn't count the failed call as an attempt. A deployed agent whose release passed on another
model goes on on that one ([agent factory](agent-factory.md)): the boss still warns of the failed
sign-in, but doesn't skip the peer for it while the other model does the work, and the peer's
**Details** say so. When no model of the release could do the task, the worker names each provider
whose sign-in failed, and the boss warns of each and skips the peer for it. The task moves on
without using an attempt only if every model failed on its sign-in: with another failure among
them, it is an ordinary failure, and its attempt counts.

The warning ends when a task of that provider succeeds on that peer, or the model of a pull request
step's round there answers. The boss keeps it only while it runs, so restarting the boss clears it
too, except where a pull request step's round still waits for that sign-in: its worker says so
again.

| Message | What to do |
| --- | --- |
| `Copilot sign-in failed on w1 at 22:02: sign in again there (…)` | On w1's machine, run the command it gives (below), then send w1 a task by name to end the warning. |
| `moved here: w1: Copilot sign-in failed at 22:02`, `handed on: w1 stopped: Copilot sign-in failed at 22:02` | Nothing for the step: another member has it. Sign in on w1. |
| `waiting for a member of #qa signed in to Copilot: …; sign in on one, then send it a Copilot task by name` | No member of the squad is signed in. Sign in on one and send it a task by name, or add a member. |
| `waiting: Copilot sign-in failed on w1 at 22:02: …, then send it a Copilot task by name, or move it (Move to…)` | The step is pinned to w1 and failed there. Sign in on w1 and send it a task by name, or [move the step](#moving-a-step-to-another-peer) to another peer. |
| `its round waits for w1: Copilot sign-in failed on w1 at 22:02: sign in again there (…); no other member of #qa can start it now: …` | A pull request step's round waits on w1 with its work ([more](pull-request-steps.md#round-sign-in-failed)). Sign in on w1 and send it a task by name: the round then goes on by itself. Or add a member that can take it. |

On the peer's machine, sign the profile in again, then check it with
`proofkin auth status --profile <its profile>`:

- `proofkin auth login copilot --profile <its profile> --gh-user <login>`, with `--host <host>`
  for an account on another host than github.com, or `--token` to give a GitHub token;
- `proofkin auth login claude --profile <its profile>`
- `proofkin auth login codex --profile <its profile>` (a browser sign-in), or `--api-key`.

After a new Copilot sign-in of the same account, the agent's next Copilot run uses it with no
restart (from v0.56.44). After a sign-in to another account, or on an older release, restart the
agent.

A peer's agent can't be signed in from the boss, and the boss can't pause one that doesn't allow
it control, so signing in again on its machine is the way out. If you can't do it soon, take the
peer out of the squads that send it work.

The warning clears once a task of that provider succeeds on the peer. A short one sent to it by
name tells you at once, for example `/delegate copilot@w1 say ok` in the agent's prompt
([commands](commands.md)). A task of another provider leaves the warning. If the task fails again,
the warning stays with the new time.

## Why is my pull request waiting in the merge queue?

With automatic merges on (`proofkin plans merge auto --profile boss`), the boss merges ready
pull requests in turn per repository, each tested on the latest main, up to 4 together in a
batch (the strict merge queue, the default), or in a train behind the first one while its CI
runs on its main merge. A pull request's CI tests its head merged with
main as main was
when CI ran; another pull request merging meanwhile can break that combination without a
conflict. The plan card and `proofkin runs show <id> --profile boss` say where it is:

| The card says | Why it waits | What to do |
| --- | --- | --- |
| **2nd in the merge queue for acme/app, after #1082** | The pull requests before it merge first, in the order they became ready | Nothing. Each takes one CI run, plus one more if main moved |
| **in batch 2 of 3 with #1159 and #1170 · CI on the batch, 4 min so far** | It is tested together with the others on a `proofkin/queue/<n>` branch: main with each merged in, in queue order, with one CI run | Nothing. If CI passes, they merge in that order; if it fails, the batch is split to find the one that breaks it, which leaves the queue for its CI-fix round while the others merge |
| **in train proofkin/queue/4 for acme/app, 2nd of 3, on top of #5: waiting for CI on the train, 4 min so far, and for #5's own CI; then it merges right after #5 with no CI run of its own** | #5, first in the queue, waits for CI on its merge of main. The ready ones after it are tested on top of it: main, #5's head, then theirs, in queue order, with one CI run. The first's card says **in train proofkin/queue/4 for acme/app, 1st of 3, with #9 and #7 tested on top of it: …** and what its own CI waits for | Nothing. Once #5 merges at the head the train tested, the others merge on the train's passing CI. If #5's head changes, the train no longer counts; if the train fails, it is split as a batch is |
| **2nd in the merge queue for acme/app, after #5 · one at a time: CI doesn't run on batch branches: add 'proofkin/queue/\*\*' to the push branches of .github/workflows/ci.yml** | The repository's workflows don't run CI on pushes to batch branches, so its pull requests aren't tested together | Add what it names to the workflow on main; the boss reads the workflows again every 10 minutes |
| **1st in the merge queue for acme/app: waiting for its agent to merge main in, and for CI on the merge; it keeps its place. GitHub's Ready to merge isn't enough: main moved since its CI ran** | Its passing CI ran on an older main, so GitHub's **Ready to merge** doesn't say the merge still builds. The folder's agent merges main in (`Merge main into <branch>`, with a `Fix the merge of main into <branch>` commit if the merge fails the step's checks) and CI runs again. The line below says since when | Nothing, unless CI fails; while CI runs on the merge, the next ready pull requests are tested on top of it in a train (below) |
| **1st in the merge queue for acme/app: waiting for its agent to resolve its conflict with main, and for CI on the merge; GitHub couldn't merge main in; it lets #9 go ahead of it, and gets its place back once ready again …** | It waits for more than CI: here the step's conflict round resolves a conflict with main. It steps aside so the next one that may merge goes on (*waiting for its agent to report it ready again* for another round) | Nothing; once ready again it has its place back, before the ones that went on meanwhile, however long its round took. Only CI on its merge counts toward the hour CI may run while it keeps its place |
| **1st in the merge queue for acme/app: waiting for CI on the merge: the boss merged main in through GitHub (its agent runs v0.50.0); it keeps its place …** | The folder's agent can't merge main in: it runs a release older than v0.53.0, isn't connected, or didn't push within 5 minutes. The boss merged main in through GitHub's **Update branch** (a merge commit) instead, and CI runs again | Nothing, unless CI fails or runs longer than an hour; then it leaves the queue |
| **1st in the merge queue for acme/app**, with the pull request ahead of it not counted | A pull request ahead of it resolves a conflict with main in its agent's round, or waits for anything but CI on its head (such as another round of its agent), so it steps aside and lets the next ready pull request that may merge go first (issue [#3041](https://github.com/mcbelton/proofkin/issues/3041)). GitHub merging main in for the boss counts as such a wait for the few seconds it takes | Nothing. Once the one that stepped aside is ready again, it gets its place back among the others, before those that joined after it, and merges when its CI passes on the new main |
| **in train proofkin/queue/4 for acme/app, 2nd of 3, on top of #5: CI passed on the train; waiting for #5's own CI, then it merges right after #5 with no CI run of its own** | CI passed on the train. The train merges once #5 has passed its own CI at the head the train tested, and main is still where the train was built | Nothing. Then the card says **… CI passed on the train and on #5; the boss merges it in order**, and those after #5 merge on the train's passing CI, in queue order, without a CI run of their own on the new main |
| **2nd in the merge queue for acme/app, after #5** again, after a train | The train stopped: #5 got ready at another head than the one the train tested, it waits for more than CI, it failed, it left the queue, one after it is no longer ready, one before it in the queue is back in line, or main moved, so the train's CI no longer counts | Nothing. The pull requests take their turns again, in a batch or a new train |
| **it broke train proofkin/queue/4 for acme/app: it left the merge queue for its CI-fix round, and joins it again at the end once ready** (or **batch**) | CI failed on the train or batch. As for a failing batch, the boss tests halves and single pull requests to find the one that breaks it, and the others merge. This one then failed its own CI, so it is the one that broke it; its card says so for up to an hour | Nothing. Its agent fixes its CI, and it joins at the end of the queue once ready |
| No place, and the step waits for CI or a person | It left the queue: its CI failed (a CI-fix round runs), CI on its update ran longer than an hour, or it waits for a person, so it doesn't hold up the others | Once it is ready again it joins at the end of the queue |
| **the boss left the merge to you: main moved since its CI ran, and this step doesn't merge main into its branch (update=off)** | The step may not update its branch | Merge main in yourself, or merge the pull request by hand |
| **the boss left the merge to you: main moved since its CI ran, and GitHub didn't merge it in: …** | GitHub refused to update the branch for another reason than a conflict, such as the boss's token lacking write access, an HTTP 422 while the pull request is still open, or the branch of the still-open pull request was deleted (*its branch doesn't exist there*) | Fix what GitHub said; merge main in or merge the pull request yourself |
| **the pull request was closed** | The pull request was closed, not merged, before or after the boss's update or merge attempt. It leaves the queue with this note | Reopen it if it should go on |
| No place, and no note | The pull request was merged, by hand or by the queue, before or after the boss's update or merge attempt | Nothing: the step ends as merged |
| No place, and **the boss left the merge to you: it changes .proofkin/, a change the boss never merges on its own (.proofkin/plan-conventions.md)** | Its ready head changes the repository's `.proofkin/`, which the boss never merges on its own, so it waits outside the queue ([more](plans.md#what-the-boss-does-by-itself)). The card shows the protected files and their diff. The plan is under **Needs you** while it waits, and the step keeps waiting without your approval | Read the diff on the card, then **Merge as owner…**. The run records your approval of that change at its head and base. The pull request then goes through the merge queue like any other. If the head or base moves, or the pull request targets another branch, the boss checks the `.proofkin/` diff again. Only an unchanged diff keeps the approval. A changed diff makes the card ask again and an old confirmation is refused. Only the owner can approve, not a peer, a link session or a stand-in ([#3040](https://github.com/mcbelton/proofkin/issues/3040), [#3366](https://github.com/mcbelton/proofkin/issues/3366)) |

The boss checks the pull request's state around each update and merge attempt (issue
[#2805](https://github.com/mcbelton/proofkin/issues/2805)). It reads it before it asks GitHub
to update the branch (**Update branch**) and again after any error, and before any
*left the merge to you* note from a merge attempt, such as *GitHub didn't report the pull
request as open* on **Try the merge again**:

- **Merged:** the pull request leaves the queue with no note. The boss never asks a person to
  merge a pull request that is already merged, even if the owner merged it by hand while the
  update was pending and GitHub answered the update with HTTP 422 (*head ref does not exist*,
  as it deleted the branch).
- **Closed:** the note says it was closed.
- **Open:** an error stays as above, with GitHub's words.

The folder's agent does the same after an update round that pushed nothing: it reads the pull
request again, clears its wait note and polls at once, and never reports the head ready from
the reading it took before the round. If the pull request was merged during the round, no
ready report goes out for the old head and the step ends as merged at once.

Right before each merge try, the boss checks the pull request again: that it still contains
main's current commit, and that it is still first in its queue (issue
[#3042](https://github.com/mcbelton/proofkin/issues/3042)). Main may have moved since its
CI check, through a person's merge or another boss's, and the pull request may have lost its
place while the boss waited for its CI. If main moved, its agent merges main in as above and
it keeps its place while CI runs on the merge, and steps aside while its agent resolves a
conflict (above); if it isn't first anymore, it waits for its turn again, at the end of
the queue if it left it. A check that waits for CI stops as soon as the pull request isn't
first anymore, so the one that is goes on. A pull request the boss was about to merge
before the strict merge queue was turned on joins the queue's end instead of merging.

A pull request the boss watches without its peer, such as one in a run resumed after its
folder's agent went away, follows the same queue (issue
[#3115](https://github.com/mcbelton/proofkin/issues/3115)). Under the strict queue it merges
only in its turn and only when its head holds the latest base. Until its turn its card says
**ready to merge; waiting for its turn: 2nd in the merge queue for acme/app, after #5**. In
its turn the boss reads main again right before the merge; if main moved, it merges main in
through GitHub's **Update branch** itself (**waiting for CI on the merge: the boss merged
main in through GitHub (worker is gone); it keeps its place**) and merges once CI passes on
that head. It never merges ahead of a pull request that keeps its place, nor on CI from
before main moved. A head GitHub reports behind main (`BEHIND`, under **Require branches to
be up to date before merging**) takes its turn the same way, to be brought up to date. While
GitHub makes it wait, for example while it computes mergeability again after the one before
it merged, it keeps its place for up to 2 minutes; paused, or with its merge held, it leaves
the queue so those after it go on. With the queue off it merges as soon as its CI passed, as
before.

A batch reads the base again before each member's merge and before each retry, and compares
it with the commit the batch's own last merge made (as GitHub or Azure DevOps reports it). If
someone else moved it, for example by merging a pull request by hand right after one member's
merge, the batch stops without merging the next member and is made again on the new base, so
it never merges a combination CI didn't test.

GitHub's merge API pins only the head (`sha`), not the base. So only branch protection's
**Require branches to be up to date before merging** (a branch protection rule or a ruleset)
makes the base check atomic on GitHub's side: GitHub then refuses a merge whose head doesn't
hold the base, even when someone merges in the moment between the boss's check and its merge.
Turn it on for the base branch of every repository the strict queue merges into. The boss's
checks narrow the window; this setting closes it. It costs the batches' savings: a batch
merges each pull request at its own head, which doesn't hold the batch's earlier merges, so
GitHub refuses every member after the first, and the boss brings each pull request up to date
and runs CI on it alone, one at a time. Choose between the safety and the shared CI runs.

The queue is in `merge-queue.json` in the boss's profile folder, shared by its running
plans. A plan that stops takes its pull requests out; if a boss stopped without doing so,
its entries are dropped after 5 minutes without being marked seen.

To merge each ready pull request as soon as its own CI passed, as before, turn the queue off
with **Merge queue** in Settings (GitHub and the tracker) or with
`proofkin plans merge-queue off --profile boss` (`strict` turns it back on). To keep the
queue to one pull request at a time, run
`proofkin plans merge-queue strict --batch 1 --profile boss`.

## Why is my pull request waiting for the base branch's rules?

A pull request step whose merge is `BLOCKED` on GitHub, or held by a branch policy on Azure
Repos, names each rule that isn't met: on its card's **Merge rules** line, in its progress and
in **Settings › Merging** › *Waiting for the base branch's rules*
([merge rules](merge-rules.md)). Some common lines:

| The card says | What to do |
| --- | --- |
| **alice to resolve 2 conversations** | The boss declined those threads, and the rules require conversations resolved. Their author resolves them (each is a link), or you do |
| **1 of 1 approving reviews still needed**, **code owners (@x) must approve src/** | Get the approval the rules ask for. The boss never approves its own pull request |
| **required check `test` hasn't started: …** | The workflow it names doesn't start on this pull request. Add the label it names to the folder's `pr_labels:`, or fix the workflow's triggers |
| **needs signed commits**, **needs a linear history** | Fix the commits' signatures or history; the step can't tell when these are met, so it names them while GitHub blocks the merge |
| **in GitHub's merge queue** | The rules require GitHub's own merge queue. The boss queued the pull request and follows it until GitHub merges or removes it |
| **Merge method: none: the repository's merge settings and the main branch's rules allow no merge method …** | The settings and rulesets allow no way to merge. The boss leaves the merge to you |

The boss never bypasses a rule, not even when its account could. If you must, bypass it on
GitHub or Azure DevOps yourself: there is no bypass button.

## A tracked run's step issues

A [tracked run](lifecycle.md#tracked-work) has an issue on GitHub, with a sub-issue for each
step. Each step's task carries its issue: the worker's commit references it
(`Refs: acme/app#15`), and the pull request with the step's work names it in a `Closes` line,
so GitHub closes it when the pull request merges. A pull request step's task carries its own
issue and those of the work it opens. Tracking never holds a run up: what goes wrong with its
issues is in the feed (`Tracker: …`) and in the evidence run's tracking problems.

| The feed says | Why | What to do |
| --- | --- | --- |
| `Tracker: GitHub's limit for creating issues was reached; 3 step issues will be created when it allows` | GitHub refuses content an account creates too fast, and the plans an agent runs with one GitHub account share one pacer, so the run started without some of its step issues. Its steps don't wait for them. The tracker makes them under the run's issue once GitHub allows it, and the run's tracking problems then say `… 3 step issues were created when it allowed`. Each is linked like the others and follows its step from where it is, even one that has ended. The tasks sent once it is made carry it, as they carry the others: their commits reference it, and the pull request step's task carries the issues of the work it opens, so the pull request's `Closes` lines name it even when its step's task went before it was made (#1695). | Nothing: the issues come once GitHub allows them. |
| `Tracker: steps api and ui have no issue: GitHub's limit for creating issues didn't allow them before the run ended` | GitHub didn't allow them before the run ended, nor in the minute more the run gives them at most. The steps ran as usual, without an issue. | Nothing for the run: its evidence run has the steps' results. To keep under the limit, start fewer tracked plans at once with the same GitHub account. |

**After a restart.** The web UI keeps a run's step issues with it as they are made, with the
steps whose issues are still to make. A run that
[goes on after its agent restarts](plans.md#plan-resume) uses the issues it had, those
made late included, so none is made twice, and the tasks it sends carry them. It makes those
still to make once GitHub allows it, looking first for any GitHub made meanwhile, and each
follows its step from where it is, even one that ended before the restart. If the run ends
first, its tracking problems name the steps left without one, as above.

**A run that passed closes its step issues.** The pull request body lists a `Closes` line
for the pull request step and each step whose work it carries, following `apply=` through
reviews and every input of a fan-in, even across members. An issue made after the pull
request task was sent can miss that list (#1695, #3611).

Once the run passes and all its pull requests have merged, the tracker closes any of its
done steps' issues still open, whether or not it can match each step to a pull request.
It checks the issues it recorded even if they aren't linked under the run issue. It also
looks for sub-issues with the step's marker naming this run or the one it resumes. A
closing comment looks like this:

```text
✅ Plan 136 (run `20261205-235915-688d4`) passed and pull request #12 merged, so step `api` is done: this issue is closed as completed.
```

The run issue closes once all its sub-issues are closed. Only run issues Proofkin made
for a run close this way, not a person's `track: #N` issue or its continuation. The tracker
leaves a reopened issue open and waits on an issue another run still uses. A step that
didn't finish as done doesn't get this close. Without a pass and confirmed merges, a
commit still waits for a pull request; steps with no changes can close as they finish.

**If an issue stays open**, look in the feed and the evidence run's `report.md`. The run's
`run.json` keeps the reasons for skipped or failed closes in `tracked.close_problems`.
After a pass with all pull requests merged, `tracked.completed` lists confirmed completions
and `tracked.pending_closes` lists issues to check again, including closes the tracker
didn't have time to confirm.

Each periodic tracker check and **Check now** (`proofkin tracker sync --profile boss`)
retries pending closes, even after a restart. The tracker checks the steps before the run
issue, even if the run issue is already closed. A GitHub 5xx leaves the close pending for
another check. A closed issue or one someone reopened leaves the retry list, and so does one
that no longer exists (deleted or transferred), is on another host, or whose number is now
another issue's. A reopen the run itself made, as when it resumes, doesn't count:
`tracked.accepted_reopens` names it. A step issue a later run took over leaves the list too,
as its text names that run. After 7 days (`tracked.pending_since` says when each started), an issue
that still can't be closed leaves it too: close it by hand. The web UI logs retries in the
feed, each problem once until it changes; the command prints them. The record keeps the
original problem and the latest retry problem for each issue, even after it closes.

**Earlier runs that didn't pass.** Runs on the same issue, such as
[Fix main first](fix-main-first.md)'s tries on a `P0` issue, each make step issues, and those of a
run that failed or was cancelled would keep the issue from closing. So when a run that passed
ends and its pull requests merged, it also closes as not planned the step issues still open
that earlier ended runs on its issue (its `track: #N`, or an issue a step names with
`issue=#N`) made, when those runs didn't pass (#2813): steps that failed, were skipped after
another step failed, or were superseded by a later run. It works per issue (#2975): a plan
finished only the issues of its work that are closed as completed once it passed, and a step
issue closes only once the issue it was made for is finished so, by that plan or an earlier
one. That issue is the earlier run's `track: #N`; for a run that made its own issue, it is
every issue the run worked on (those its steps name with `issue=#N`), so its step issues wait
until all of them are finished. A step with `issue=#N` works on #N itself, which stays as it
is. A run with `track: #10` and a step on `issue=#20` loses its step issues once a later plan
finishes #10, while the step issues of a run that made its own issue for #10 and #20 stay open
until #20 is finished too. A plan that passes but leaves its issue open closes nothing. It
leaves alone the runs it resumes, other runs that passed, a running plan's step issues, closed
issues and sub-issues a person made. Each gets a comment naming the plan that did the work:

```text
⏭️ Plan 137 (run `20261206-101500-1a2b3`) passed and pull request #12 merged, doing the work plan 136 (run `20261205-235915-688d4`) was for. That run ended without finishing it, so its step `check` won't be done: this issue is closed as not planned.
```

Once every issue the earlier run worked on is finished, its issue, if the run made it, closes
as completed when nothing under it is open, as below.

**Left over from before the fix.** Runs that ended before the release that fixes #2813 left
such step issues open, and issues *In progress* on the board after their plan ended. The first
`proofkin tracker sync --profile boss` (or **Check now** on the **Tracker** card) after the
upgrade cleans them up once: it closes those step issues as not planned, as above, and takes
each open issue *In progress* that no running plan on this agent works on back to the status it
had before its last plan (*Ready* if that isn't known), clearing its `Agent` field and, when
its last plan is known, commenting what it merged and left. One whose `Agent` names someone
other than the last of this agent's runs on it left there (its agent on its own issue, a
step's agent on that step's), or that none of this agent's runs worked on but whose `Agent`
names someone, stays: it may be another agent's plan, running now. It runs only on a tracker
sync, never on the running agent's periodic check, and reports what it did in the feed
(or the command's output). It is recorded in the profile's `tracker-cleanups.json` once it ran
with no problem; after a problem, such as a run kept for a restart that can't be read (then it
changes nothing), the next sync tries again. To run it again, remove `"2813"` from that file.

A run's issue left open for its sub-issues is closed once they all are, checked every 10
minutes by a running agent: the **Tracker** card lists it under *Left open until their
sub-issues close*, and **Check now** (`proofkin tracker sync --profile boss`) closes what can
be closed at once.

### A stopped run whose issue is closed

A run that was cancelled or failed leaves its issues open, back to do. Once every issue it
worked on (its `track: #N`, and those its steps name with
`issue=#N`) is closed, by anyone and for any reason, the agent closes as not planned the issues
that run made: its step issues, and its own issue if it made one
([#4674](https://github.com/mcbelton/proofkin/issues/4674)). It looks when the run ends, then on
each periodic tracker check and **Check now**, so the issue may close before the run ends or long
after. One comment says why, on the issue the run was tracked on; an issue you named with
`track: #N` gets the comment and no other change:

```text
⏹️ Plan 136 (run `20261205-235915-688d4`) ended without finishing, and the issue it worked on, #10, is closed, so what it left won't be done. The issues it made for that are closed as not planned: #11, #12.
```

The run's issues stay open:

- while one of the issues it worked on is open or can't be read, or when its plan named none;
- while the run is resumed, in the web UI or a terminal, or waits to be, by itself or as you
  queued it, and while another plan running in the agent uses one of them. A run that stopped
  for a reason the agent resumes it for by itself is left alone for an hour, unless its resume
  is written down sooner;
- when another ended run that didn't finish worked on it (`issue=#N` or `track: #N`): that issue
  stays, and the others close;
- while a later run that didn't finish took one of its step issues over, until every issue that
  run worked on is closed too. If this machine has no record of that run, the issues stay open,
  and after 7 days the feed and the run's problems say so: close by hand what isn't planned;
- when the number is another issue's now, as in a repository made again under the same name;
- when the run's record doesn't say that it made them (`tracked.made` in its `run.json`). Runs
  that ended before the release with #4674 kept no such list. An issue a person or your own
  account filed isn't on it, nor is an issue a plan names, a step issue taken over from an
  earlier run, one the run found again by its text after GitHub didn't answer whether it made
  it, or an issue that continues a full one.

It happens once for each time a run ends, so an issue you reopen afterwards stays open. If GitHub
fails a call, the next checks try again for up to 7 days, with no second comment, and the feed
says what failed. A closed issue that is on the board goes to *Done*. A **Resume** while the
agent is closing them is refused, for that run and for any other tracked on one of them, such as
a later run that took a step issue over: resume it again once that is done. **Resume** on such a run
reopens the issue it was tracked on at once (its own, or the `track: #N` one), and a step's
when the step runs again; nothing closes them this way while the resumed run goes on, and when
it ends the same way, it decides again with a comment of its own. A run tracked in Azure Boards
follows the same rule for its Tasks, with differences
([Closing what a stopped run left](azure-devops.md#closing-what-a-stopped-run-left)).

### Leftover step issues, board status and new issues

These rules keep the tracker true to the plans that ran
([#2813](https://github.com/mcbelton/proofkin/issues/2813),
[#2785](https://github.com/mcbelton/proofkin/issues/2785),
[#2814](https://github.com/mcbelton/proofkin/issues/2814)). Closing leftover step issues is
under **Earlier runs that didn't pass** and **Left over from before the fix** in
[A tracked run's step issues](#a-tracked-runs-step-issues).

**A resolved incident closes with its stale step issues.** When a *Fix main first* incident is
resolved and main is green again, its open step issues from failed or skipped runs close the
same way, as not planned, with a comment naming the plan, and the incident's issue closes
with them.

**"In progress" means a plan works on the issue now.** When a plan ends and its issue stays
open, because only part of it merged, the issue goes back to the board status it had before
the plan started (*Ready* when that isn't known) and its *Agent* is cleared. A comment says
what merged and what is left. It no longer shows *In progress* with an agent's name when no
plan works on it.

**A stopped plan's card leads with where its work is.** When a stopped run goes on in another
plan, through a resume or a continuation (`base=`), its card's first line says so (*Its work
goes on in plan 2393 · ship runs there on belton-cpc3-peer2*). How it stopped (*Earlier, ship
was cancelled by you at 11:08 PM.*) is history under it, and the step's chip reads *in plan
2393*, goes to that plan, and has a ring instead of a coloured dot on the old card. A failed
run is *No longer needed* when later plans on its issues (its `track: #N`, and those its steps
name with `issue=#N`) passed with their pull requests merged and closed every one of them as
completed: the plans the tracker names when it closes the run's leftover step issues. Its card
says which issues and plan (*No longer needed: #2698
fixed by plan 2312 (#2707)*), keeps its evidence and leaves *Needs you*. **Resume…** then asks
first. While some of its issues are still open, it stays in *Needs you*, **Resume…** doesn't
ask first, and its card says which a later plan finished (*#10 finished by plan 2312 (#2707);
still to do: #20*) (#2975). An issue another plan finished is said with that plan (*#15 by
another plan*). Nothing changes in what the runs did or keep.

**Issues filed outside Proofkin reach the board.** Each time the tracker looks, the tracked
repository's open issues filed since its last look, such as ones made with `gh issue create`,
go on the board as *Ready*, so **Board items** lists them. Only issues filed by the tracker's
account or by someone who can push to the repository (its owner, members and collaborators)
go on it: an issue anyone else files, as anyone can on a public repository, stays off the
board, and **Add existing issues** with its number adds it. The first look after linking only
notes where it is. `proofkin tracker link <owner/repo> --new-issues label:<name>` narrows this
to issues with that label, and `--new-issues off` turns it off.

**Add existing issues asks what to add.** It says first how many items it will add, and
offers:

- the open issues that aren't on the board (the default);
- the issue numbers you type, such as `2804, 2805`, and only those (the `numbers` of
  `POST /api/tracker/add`);
- everything: every issue and pull request.

While it runs, it shows its progress (*Added 182 of 410…*) and keeps going if you leave the
page. When it ends, the result stays, and it says what was added: *Added 410 items: 7 open
issues to Ready, 403 closed ones to Done.*

## Slow work and overload

Each peer in `GET /api/state` has:

| Field | What it says |
| --- | --- |
| `load` | `running` and `queued` tasks, its task `slots`, how many of those are `yours`, `waiting` (tasks waiting on `github`, the `owner` or a `team`, which don't hold a slot), `paused`, and `no_powershell` when its report says it takes no step with a shell: `missing`, `bringing` (Proofkin brings it one) or `other` |
| `machine` | The machine's random `id` (never a host name), `tasks_running`, `checks_running` and `checks_waiting`, for every agent sharing that Proofkin home |
| `check_costs` | What each check typically costs it, by folder: `millis`, and `peak_memory` and `cpu_millis` where its platform measured them (the median of its last 5 passing runs) |
| `telemetry_note` | For a peer on an older release, what it leaves out and the release to upgrade to |
| `tools` | The [tools its models' shell needs](#a-tool-a-models-shell-needs-is-missing), as its sandbox ran them: each one's `name`, whether it is `ok`, its `version`, whether Proofkin is `bringing` it or `brought` it, with its `size` in bytes, and `why` it is missing, why it couldn't be brought (`failed`) and what helps (`help`); `null` from an older peer, or one that doesn't share its machine's readings |
| `housekeeping` | What its work keeps on disk (`footprint`: its worktrees, their build caches, its task branches and the model's session logs) and its `last_cleanup`, with when it measured them (`at`); `null` from an older peer, or one that doesn't share its machine's readings. The **Peers** list shows them under each peer's **Details** ([more](housekeeping.md#on-the-peers-list)) |
| `device` | Whether its machine is company-managed, as its hello last told: `management` (`managed` or `personal`) and `source` (`found` on the machine, or `set` by its owner); `null` when it is unknown, as from an older peer. Work repositories and Microsoft 365 content go only to managed machines ([more](work-repositories.md)). The **Peers** list shows it under each peer's **Details** |
| `devbox` | The Microsoft Dev Box its machine is, as its hello last told (`dev_center`, `project`, `name` and `source`); `null` when it told none, which another person's peer does unless it shares its machine's readings with you |

The peers message also has `machine_history`: the last hour of each machine's samples, by
machine `id`, oldest first, each dated by the boss's clock (`at_ms`).

The web UI's **Peers** list and `/peers` show the same; `proofkin machines --profile boss`
prints each machine's last hour as charts with its checks' typical costs (see
[Machine telemetry](accounts-and-profiles.md#machine-telemetry)). A check that takes most of a machine's
memory shows there as its peak memory.

- **Task slots** are per agent: a serving agent runs 2 tasks at a time and queues the rest.
  A folder can allow fewer editing tasks at once (`proofkin share tasks app 1 --profile
  worker`).
- **Check slots** are per machine: every agent on a machine with the same Proofkin home
  shares them, across profiles. The default is a quarter of the logical processors, at least
  one. Set `PROOFKIN_CHECK_SLOTS` to the same number in each agent's environment. Checks
  whose last five runs took under 30 seconds skip the queue
  (`PROOFKIN_CHECK_SLOTS_QUICK_SECS`).
- A `perf` check runs alone: it waits until every check slot is free, takes them all, and
  the checks queued after it wait until it ends, so a busy machine can hold it back for a
  while. Quick checks that skip the queue aren't held back
  ([Performance tests](commands.md#performance-tests-perf)).
- So two workers on one machine don't double its builds: a squad picks the least loaded
  machine, and `checks_waiting` shows checks held back.
- A machine's task budget (`PROOFKIN_MACHINE_TASKS` or `--machine-tasks`) caps the tasks of
  all its agents together, but each agent enforces its own: an agent without one starts tasks
  whatever the others run. The boss counts the lowest budget the machine's agents report, and
  an agent without one doesn't erase it ([what the card says](#a-machines-task-budget-and-the-bosss-proposals)).
  By the last report of any member on a machine, the boss places no squad step on an agent of
  a machine with no free slot while a member on another machine can take it, and moves none
  there, nor a pull request step's round ([more](plans.md#squads-and-plans)).
- An agent in WSL counts with its Windows host's agents, against the budget they report, once
  they confirm it. One that says as it starts that bosses count it as a machine of its own
  says why: see [When it can't](wsl-host.md#when-it-cant).
- Checks can be slow for where the worker's work folders are, whatever its machine's load: see
  [A worker whose builds run slow](#a-worker-whose-builds-run-slow).

What usually makes a pull request slow:

- CI time: each maintenance push waits for its checks again.
- A CI fix or conflict update takes a task slot on the folder's agent, then waits for a
  check slot for its checks. A busy worker queues it. On a squad, the step moves to a member
  that can start the round now; while none can, the round waits there for the first free
  slot, its card saying why no other member can take it.
- `main` moving often: each move can mean another conflict update.
- Waits for people: review threads, sign-offs, or a merge with automatic merges off.
- A round stopped for the machine or by GitHub's connection, tried again after 10 and then
  30 minutes.

### A machine's task budget and the boss's proposals

The boss reviews its peers' machines every minute and may propose a lower machine task budget
for one under pressure ([capacity](accounts-and-profiles.md#capacity)). Its card under **Connected peers**
shows what it proposed and what you can do about it.

| You see | What it means, and what to do |
| --- | --- |
| *office and office2 enforce its task budget of 1; reader runs without one and starts tasks regardless* | Each agent enforces its own budget, and the machine counts the lowest any of them reports. Set the same `--machine-tasks` on reader (`proofkin agent limits --machine-tasks 1 --profile P`) so it holds the machine too. |
| *Without a task budget, its agents run up to 8 tasks* | None of the machine's agents enforces a budget, so its agents' slots add up. |
| *Capacity proposal for reader* | A proposal goes only to the agents that don't enforce its budget yet: those without one, and those whose own is higher. When others enforce it already, it says who gets it and who runs without one. |
| No proposal for a machine whose processors stay busy | Processor use over the ceiling alone proposes nothing: a build machine keeps its processors busy. It counts only with harm besides in the same hour: memory or disk ran short, a check ran past twice its usual time, or a task or check waited for the ceiling. |
| A proposal you saw is gone | It leaves the card once it no longer applies: its change is in effect at the agent; for a lower budget, the machine stayed under its floors and ceiling for an hour since; or a day passed without the boss proposing it again. One you applied stays for a day instead, unless you dismiss it, a newer one replaces it or the boss restarts. |
| **Apply…** on a proposal | It shows each agent it changes, with its limit now and after, and changes nothing until you confirm. Then the card says which agents took it. For one that refused, didn't answer or doesn't let this agent change its limits, it says why and gives the command to run on its machine. *Not known whether reader took it* means reader didn't answer in time: check its limits, or choose **Apply…** again, which asks only the agents that haven't taken it. If the dialog says the proposal is out of date, no agent's limits were changed. |
| No **Apply…** on a proposal | No agent it goes to can be asked: each took it or has it already, isn't connected, or doesn't let this agent change its limits. The card says which. |
| **Dismiss** on a proposal | It takes the proposal off every card it is on. The boss doesn't propose that change for that machine again for a day, even after a restart, unless new evidence comes: memory or disk ran short 3 times since, or a check went past twice its usual time since. If **Dismiss** fails, the reason shows under the button and the proposal stays. |

### A slow resume preview

With `PROOFKIN_DEBUG_RESUME=1` on the boss, it logs a line for each part of the two
`resume-preview` requests: its time, and what it read and checked (`files`, `bytes`, `hashes`,
`hashed_bytes`, `signatures`, `receipts` and `ledger_entries`). The counts leave out folder
listings and files that aren't there. When a repeat read is faster with the same counts, the
difference is in what the machine does to open and read the files, not in Proofkin's work.

The boss prepares the previews of the 20 newest runs that can be resumed, in the background,
when it starts and each time the runs are listed (`GET /api/runs`), as a page does when it opens
and when a run is saved. It verifies each run, and finds which run each pull request receipt is
of. A preview reuses that while no file in the run's folder changed, so its `signatures` count
is 0. Another count means the preview verified the run itself: the run is an older one, it
changed, it doesn't check out, or the boss just started and hadn't got to it. What verifying a
run proved is kept in memory only, for the 64 runs used last. Which run each receipt is of is
also saved, in the profile's `pull-request-runs.json`, so a preview right after a restart reads
no other run's receipts but those saved since; without that file, as on the first start after an
upgrade from a version that didn't keep it, the receipts are all read once. Starting a resume
never uses any of it: it verifies the run in full, and again just before it starts, whether from
the web UI, with `proofkin runs resume` or automatically.

| Part | What it does |
| --- | --- |
| `wait to start` | Waits for a thread to do the work. |
| `load and checks` | The sum of the parts down to `runs index`. |
| `run record` | Reads the run's `run.json`. |
| `signatures and hashes` | Checks by their hashes that the run's record, its patches, the work context its steps got and its `metrics.json` are the ones it had when it was verified. If they aren't, or none were, it verifies each step: its signature, and the hashes of its output, its patch and its work context. |
| `runs in progress` | Reads whether the run is still going. |
| `plan and patches` | Parses the plan, and reads the patches again. |
| `receipts` | Finds the run's open pull requests, if it has an unfinished pull request step: lists the profile's `pull-requests` folder, and reads the run's own receipts and those saved since the last look, whichever run they are of. |
| `what resumes` | Works out what is reused and what runs again. |
| `runs index` | Looks for a run that resumed this one. |
| `ledger` | The sum of `ledger file`, which reads the run's `metrics.json`, and `ledger entries`, which parses it. |
| `profile and skills` | Reads the profile's settings and skills. |
| `summary` | Builds the answer. |
| `preflight …` | Only for `/placements`: checks the plan in one place a step could run. |

## Moving a step to another peer

When a step's peer is busy or slow, or must go away, move the step: **Move to…** on its card
(or **Move…** on its chip) opens **Move step**, where you pick a connected peer or squad that
can run it in its folder ([more](plans.md#plan-move)). A step that hasn't started, or is
queued, just goes there, even to a peer it was on before, such as a member of its squad that
turned it down. If that peer can't take it for another reason, the step fails saying why
([messages](#what-the-messages-mean)), not `<peer> is not connected`. A running step stops on
its peer, so for one the dialog first asks the boss how far it got, and says what each button
does (#1600):

- **How far it got:** the attempt its model is on, or a pull request step's round, the model's
  tool calls and edits in it, and the check it runs (*attempt 2 of 3: 14 tool calls, 3 edits
  to 2 files; running check test*).
- **Move now** stops it at once, its model and checks. It runs again from the start where you
  move it, in the same folder, and what its attempt hasn't committed is dropped (*w1 stops it
  and its check test now, dropping what attempt 2 of 3 hasn't committed: 3 edits to 2
  files*); a pull request step goes on as below. `proofkin plan move` moves it now too.
- **Move when this attempt ends** (**Move when this round ends** for a pull request step's
  round), the main button while a round runs or an attempt another may follow, lets that
  attempt or round finish first. The step keeps running on its peer, its card saying where it
  goes (*moves to @w2 once attempt 2 of 3 ends (moved by you)*), and moves as its next attempt
  begins, or, for a pull request step, before its next round, with nothing dropped. It stays
  if that attempt or round finishes the step. Opened again, the dialog says it is **Moving
  already**, and a new move, such as **Move now**, takes its place. The boss doesn't keep such
  a move across a restart: the step then stays where it runs.
- **A step on its last attempt only moves now**: that attempt ends the step, done or failed.
  Most steps make one attempt (`attempts=` in the plan gives more), so for them the dialog
  offers only **Move now** and says why (*It can only move now: this attempt, its last, ends
  the step.*). Let it finish where it runs to keep its work.

A pull request step moves once its pull request is open, and the peer it goes to takes the
pull request over ([more](plans.md#plan-move-running)). A round in progress:

- **A review round or CI fix goes with the step.** Its peer stops the round and hands on what
  it changed and hadn't committed, as a patch from the commit it worked on (build and tool
  caches left out), with its model's answer if the model had finished. The new peer applies
  the patch in its round of the same kind, on the same head, before the round's model or
  checks run. When the answer came with it, the round's checks run on it again without
  running a model; else the model goes on from the changes, told so, and the checks run on
  its work. Its card says which ([messages](#what-the-messages-mean)), and the round's report
  says *It went on with the work w1 handed on when the step moved here.* A round waiting to try
  again after its model timed out hands on the work it kept for that try the same way
  ([#1677](#when-a-rounds-model-times-out)).
- **A conflict round's changes are dropped**, and the new peer goes on with the next round.
- **Between rounds** nothing is dropped, and the dialog only offers **Move now**.

The review round or CI fix starts over, its model too, when the patch doesn't apply on the new
peer (its card says why), the pull request's head moved, or the new peer's round is of another
kind, such as a CI fix of another check. It also starts over when nothing is handed on: the
stopped peer didn't answer within a minute or isn't connected (the boss moves the step
anyway), the changes are over 4 MB, or either peer runs an older release.

To start a running step again on the peer it already runs on, such as when its model says
nothing for long, press **Restart attempt** on its card, or name that peer in
`proofkin plan move` ([more](plans.md#plan-restart-running)).

To move many steps at once, **Move to…** on a plan's card, or **Move its steps to…** on a
peer's card (under **Details**), moves them all, the running ones now
([more](plans.md#plan-move-all)).

## Plan check messages

The plan check runs as you type in the web UI and before a plan starts.

| Message | What to do |
| --- | --- |
| `about: a plan's description has at most 6,000 characters (this one has 6412)` | Shorten `about:`. Put long background in knowledge (`context=`) instead. |
| `verify=test is in the task text, so it isn't used as an option: options go before what to do; put it in backticks if it is an example` | A warning: a word that looks like an option comes after the task text, where it is plain text. Move the option before the text, or write it in backticks (`` `verify=test` ``) if it is only an example. |
| `step review checks the work of impl on the same peer (worker): name another peer, or use a squad` | A warning: a step that checks another step's work (`apply=`) runs on the peer that made it. Name another peer, or a squad. |
| `step review checks the work of impl on the same peer (worker): only worker in #dev can run it` | A warning: the squad has only one member that can run the step, and it made the work. Add a member, or name another peer. |
| ``it reviews the work with attempts=1: a whole-change review often passes its model's hour, and its run then goes on past it only once; give it `attempts=2` so its work goes on in another attempt`` | A note (`review-attempts`) on a review step (named `review`, `code-review`, `review-a` and the like, or its text starting with *Review*) with `verify=` checks and one attempt. The plan still runs. **Give it attempts=2**, or add `attempts=2` yourself. Drafted plans give such steps `attempts=2`. |
| `The owner merges: project shop keeps merges with the owner.` or `The owner signs off: repository github.com/acme/web keeps sign-offs with the owner.` | A note (`owner-keeps`) on a pull request step or a sign-off of yours: the setting of the plan's project or of the repository [keeps it with you](plans.md#keep-merges-and-sign-offs-with-the-owner). The plan still runs. To say it in the plan too, put `merge=owner` on the step, or `delegate: off` on the plan. |
| `The owner merges: project shop's setting couldn't be read.` or `The owner signs off: the repositories' settings couldn't be read.` | A warning (`owner-keeps`): a setting that can't be read keeps merges and sign-offs with you. Its file may be damaged, the project may no longer exist (`…, as there is no such project`), or the peer that shares the folder isn't connected (`…, as it isn't known which repository this is`). Check it with `proofkin project list` or `proofkin inbox repo list`, or connect the peer, then check the plan again. |
| A note about a review step written as "change nothing" with `verify=` and `attempts=1` | A note: when its checks fail on the work it reviews, the plan sends that work back to the steps that made it, with the review's findings and the checks' output, then reviews it again, at most 2 times; after that the review fails and its card offers **Fix with these findings** and **Try again** ([more](evidence-driven-development.md#review-that-changes-nothing)). Findings it reports while its checks pass don't send the work back. Let the review fix what it finds and report what it changed, unless you want a report only. |
| `it asks for runs on Linux, and no member of #devboxes runs Linux: w1 and w2 run Windows` | A warning: the step asks for runs on an operating system, and every member of its squad told the boss its OS, none of them that one. A step asks with `os=linux` (or `windows`, `macos`), or with a clear request in its text: an instruction to run, test, build, check or reproduce there (*Run the tests on Linux*, *then run 200-run loops on Linux and Windows*, *On macOS, run the e2e tests*), or a run passing there that the step waits for or must make true (*once the loops pass on Linux*, *the tests must pass on Windows*). A system only mentioned doesn't count: in a statement (*CI runs on Linux*, *fix the test that fails on Windows*), as what something is about (*the notes on Windows support*), in a sentence that says not to, or in backticks. On a sign-off, it names the squads of the steps it runs after (`no member of #devboxes, where the steps it checks run,`); on a step that names a peer, `no peer it may run on (w1)`. Peers on an older release tell no OS, and a squad with such a member gets no warning. | Add a member that runs that OS to the squad, or move that part to a step on such a peer. If the step doesn't need that OS, take out its `os=`, or reword the request. If the plan runs as it is and the steps report they couldn't run there, a delegated sign-off waits for you rather than send them back. |
| `belton-devbox-ai is a personal machine, and folder 'app' there is a work repository (it is on GitHub Enterprise, contoso.ghe.com): work repositories stay on managed machines. Pin the step to a member on a managed machine.` On a machine not known to be managed it says `belton-devbox-ai is a machine not known to be managed, and …` and ends ``…Pin the step to a member on a managed machine, or, if belton-devbox-ai's machine is company-managed, run `proofkin agent device managed` there and start its agent again.`` For a step with Microsoft 365 content it says `…, and the step carries Microsoft 365 content: Microsoft 365 content stays on managed machines.`; for a step or sign-off given the results of a step in a work repository's folder, `…, and the step is given the results of step 'build' in folder 'app', a work repository's (it is on GitHub Enterprise, contoso.ghe.com): work repositories stay on managed machines.` | An error: the step is pinned to a member whose machine isn't company-managed, in a folder there that is a [work repository's](work-repositories.md#what-makes-a-repository-a-work-repository), it is given the results of a step in one (directly or through other steps, whatever its own folder), or it carries [Microsoft 365 content](work-repositories.md#microsoft-365-content). A fallback (`or #squad`) doesn't help: the pinned member is still refused. Pin the step to a member on a managed machine, or send it to a squad, whose placement skips such members. If the machine is company-managed, run `proofkin agent device managed --profile <its profile>` there, start its agent again, and check the plan again. |
| `no online member of #devs that can run it is on a managed machine: belton-devbox-ai skipped: a personal machine; work repositories stay on managed machines` | An error: the step goes to #devs (or `#any`) in a work repository's folder, it is given the results of a step in one, or it carries Microsoft 365 content, and every online member that can run it is on a machine that isn't company-managed, so placement would skip each. Bring a member on a managed machine online, add one to the squad, or, if a member's machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again. |
| `Reading an old copy of folder 'shop' (acme/shop): its clone in /home/alice/.proofkin-repos/alice/shop stays at commit 1a2b3c4, made 41 hours ago, not brought up to date with its repository: the update would overwrite its local changes` | A warning (`old_clone`): the boss couldn't bring its clone of the folder's repository up to date, so it read the clone's plan conventions and skills as they are. The plan still runs. In the clone, do what the reason says: stash the local changes (`git stash`); switch back to the linked branch (`it has branch … checked out, not main`); push the commits the repository hasn't, or move them to another branch (`its main has 2 commits the repository's hasn't`). For `couldn't fetch the repository's main`, check that the repository's host can be reached and that its account works: `proofkin github status --profile alice` names the profile's GitHub account, and a repository connected to an account of its own (on Azure Repos, every one) uses that account ([Repository accounts](repository-accounts.md#after-it-is-connected)). For `a task works in it now`, wait for the task to end. The next check brings the clone up to date ([the boss's linked clones](lifecycle.md#linked-clones)). |
| `nothing in this plan can tell a run that did its work from one that didn't: add expect= to its step` | A warning on a scheduled plan with no claims and no `expect=`: a model that couldn't do its work still answers, so its step ends done and each run would count as done. Add `expect=*word*` to the step, naming a word only its finished answer says, and say in its text to answer with it ([more](#a-schedule-that-says-done--nothing-proven)). |
| `expect=` is refused, or its message says the pattern must match the whole answer | `expect=` is for steps a model runs, once, with one word and no spaces ([more](plans.md#step-answers)). A pattern without any `*` takes only the whole answer: write `expect=*word*` to find a word anywhere in it. |
| `it asks to change a path no task may change: config/.env.local may contain credentials. If it only reads or mentions the path, name it after "Read first:", "Follow" or "see"` | An error on a model step, so the plan doesn't start: its own words ask to change a path no task may change wherever it runs, and the reason is the one its task would be given: `<path> may contain credentials` (`.env` or a `.env.*` file, `*.pem`, an SSH key such as `id_ed25519` or anything under `.ssh`, in `.proofkin/` too), `<path> is tool configuration that could run code; edit it yourself` (`.git/hooks/pre-commit`, `.git/config` and the rest of `.git/`, `.vscode/`, `.github/hooks/`, `.mcp.json`, `.gitmodules` and the like) or `<path> is outside the workspace` (an absolute path, `~/…`, or a path `..` leads out of its folder). Such a name counts with or without an extension (#2443). The check counts the files a step changes as the overlap warnings do: a path counts only in a sentence that says the step changes it (*Change*, *Add … to*, *Edit*, *Remove … from* or *Create*, or a list under one), not where it says not to change it (*don't change X*, *leave X as it is*) or cites it (*as X asks*). If the step only reads or mentions the path (a test that `.proofkin/x.pem` stays refused, or *add `.env` to .gitignore*, say), put it after *Read first:*, *Follow* or *see*; otherwise make that change yourself, as no task may. A file in `.proofkin/` that isn't a credential file passes once the step names it as a file it changes ([more](security-model.md#what-tasks-may-do)). |

## A schedule that says "done · nothing proven"

A scheduled run whose plan has no `claim:` lines, and whose steps all ended done, shows
**done · nothing proven** on the schedule's card, in its past runs and in **Last run**, and
`unverified` as `last_status` and as the `status` of its entry in `recent_runs` in
`GET /api/schedules`. It is neither passed nor failed, and a schedule whose claims were
proven stays **Passed**. It says that nothing in the run could tell whether the steps did
their work. A step whose model never did its work (a tool it couldn't reach, a folder it
couldn't read) still answers, so the step ends done.

- **See what a run said.** Open the run's step in **Tasks** (**Show in Tasks** while it runs,
  its plan after) to read the step's answer. A model that couldn't do its work usually says so
  there.
- **Make the step fail on its answer.** Add [`expect=`](plans.md#step-answers) to the
  plan's step, with a word only a finished answer says, and tell the step's model to answer
  with it: `check @keeper:work expect=*checked* Read both Dev Boxes, then answer "checked" and
  what you found`. Write the pattern with a `*` at each end, so a word anywhere in the answer
  counts. An answer that doesn't match fails the step and the run: the schedule shows
  **Failed**, and the step's card says why. The model is also told to end its answer with
  `NOT DONE: <why>` when it couldn't do the work, which fails the step the same way without an
  `expect=`.
- **Or prove something.** A plan with a claim that a check or a sign-off proves shows
  **Passed** when the claim is proven. A scheduled run must end on its own, so a sign-off makes
  the schedule wait for you ([a run that waits for a person](plans.md#scheduled-plans)).
- **Change the plan.** **Edit** on the schedule's card, then **Save changes**: the
  plan check warns while no claim and no `expect=` are there. Runs already saved stay
  `unverified`; the next run starts with the new plan.

## A release that is paused or needs you

[Automatic releases](releases.md#when-a-check-fails-paused-being-fixed) pause on a failed check
and have it fixed, and hold in **Needs you** only what the boss may not repair. **Tasks →
Releases** shows the release's card with what failed and what it waits for. Each case below
says what to do.

| What you see | What it means | What to do |
| --- | --- | --- |
| **Paused: being fixed**, with an issue, plan or pull request and what the release waits for | A check failed twice (the boss re-ran it once), and the release waits for its fix: a `P0` issue that [Fix main first](fix-main-first.md#how-a-release-uses-it) plans, whose pull request may merge while a bump waits. The release goes on by itself once the fix is in: the bump's branch takes the new main, or main's checks pass on a commit with this version. | Nothing; follow the issue or plan the card links. If the issue has no plan, check that Fix main first is on for the boss ([the setting](fix-main-first.md#the-setting)). To go on before the fix is in, use **Resume** while there is no tag yet (`proofkin release resume --repo OWNER/REPO`): it asks first, naming what isn't fixed yet, and then runs the failed check again, never skipping one. |
| **Paused**, saying it was paused by hand | You or someone paused it with **Pause** or `proofkin release pause`. A fix landing or main passing again doesn't end it. | **Resume** it, on the card or with `proofkin release resume --repo OWNER/REPO`. |
| **Needs you** after two repairs of the same release, or after a fix that failed, with what was tried | The boss repaired this release twice and it failed again, or the fix for it failed. It starts no other repair. | Read what was tried on the card and in the audit log (`proofkin audit`). There is nothing to resume: the release goes on by itself once the failed check passes on GitHub (**Re-run failed jobs**), or once the issue of the failed fix is closed as completed. After two repairs and before the tag, you can also fix the cause on the default branch: bring the bump's branch up to date with it, or, once the bump merged, let the release take the newer commit. |
| **Needs you** after a second version in a row failed at its tag's workflow | A version failed at its tag's release workflow and was fixed as the next patch version, and that one failed at its tag's workflow too. The boss doesn't go on by itself. Tags never move. | Find why the release workflow fails (its log, secrets and runners), correct that and re-run that tag's workflow on GitHub. The release goes on by itself once it passes. |
| **Needs you** on assets, checksums or provenance | The boss never repairs these by itself. | Check what is missing or doesn't match on the release page and correct it, then turn automatic releases off and back on: `proofkin release auto off --repo OWNER/REPO`, then the same with `on`. |
| An unfinished release, unpublished, with a note naming its successor | Its tag's workflow failed twice, and the tag stays where it is. The fix went out as the next patch version, which replaces it. Its card and the audit log name both. | Nothing: don't publish it or move its tag. The successor is the release. If the successor is the one that needs you, see above. |
| A deploy that went back, with a `P0` issue | The new version didn't start or failed its check, so the boss went back to the last version that ran and won't install the new one again. | Read the `P0` issue, which Fix main first takes like any other. The version that ran keeps running; fix the cause the issue names. |

A release that doesn't move after a restart is still paused, not lost: the boss keeps its state,
its re-runs and its repairs, and goes on from them.

## After a deploy or upgrade

- **The web UI's link changes when the agent restarts.** Tabs already signed in stay
  signed in. Scripts that use the link's token get `missing or wrong access token`: print
  the new one with `proofkin open --print --profile boss`.
- **Plan runs go on after a restart.** Running steps are asked for again once their peers
  connect; a peer keeps a step's result for 24 hours. The boss names to each peer the steps
  its kept runs wait for there, so the peer keeps them up to 30 minutes rather than 120 s
  ([more](#a-step-stopped-with-no-longer-waits-for-it)). A tracked run goes on on the issues it
  had, and makes the step issues GitHub's limit still held back
  ([more](#a-tracked-runs-step-issues)). Don't resume a run that is still going.
- **Check each agent's version.** `proofkin --version` on each machine; the **Peers** list,
  `/peers` and `version` in `GET /api/state` for connected peers (an older one is marked
  **older than this boss**, and `older_than_boss` is true). Upgrade one with **Upgrade to
  vVERSION** or `proofkin peers upgrade <name> --profile boss`.
- **Agents that share one install end on the same version.** Asked together, one installs
  the release and the others restart onto it without installing it again; the feed says
  **its install already had this release**. One that found another install going on and
  refused with **try again** after waiting 2 minutes is asked again by the boss after 30
  seconds, up to 3 times (**retry 1 of 3**). If the feed says **Stopped asking**, ask again
  once the other install has finished
  ([more](internet-p2p.md#shared-install-upgrades)).
- **`v0.57.0 isn't installed again on this machine`.** An automatic release deployed that
  version here, and it didn't start or failed its check, so the boss went back to the last
  version that ran. The message has the reason. Wait for a later version, which installs
  normally, and see
  [When the new version doesn't work](releases.md#when-the-new-version-doesnt-work).
- **A pull request step waits for the member that holds its branch.** When that member
  installs or restarts onto an upgrade, the step waits for it, and its card says so (`waiting
  for worker, which has the branch from step review, to finish its upgrade and come back`).
  The wait, and what happens when the member stays away, are in
  [what the messages mean](#what-the-messages-mean).
- **The boss doesn't restart a member for an upgrade while a step is about to take its
  branch.** While a pull request step of a running plan is about to take a branch a member
  holds (the steps before it are done and it hasn't started), the boss doesn't ask that member
  to upgrade when idle, by hand or automatically: idle, it would restart before the step took
  the branch. The feed says **Will ask worker to upgrade to v0.40.0 once step ship has taken
  the branch it holds from step review**, and the boss asks once the step has taken it. A
  request the member already had isn't taken back, and **Upgrade now** isn't held back: the
  step then waits for the member as above ([more](pull-request-branch-holder.md)).
- **A peer that holds pull request branches upgrades between rounds.** Its pull request steps
  don't hold it busy between their looks, so once no other task, round or check runs on it,
  it upgrades, keeps its branches and resumes their rounds on the new version
  ([more](pull-request-branch-holder.md#a-peer-that-holds-branches-upgrades-between-rounds)).
  Until then a round on a peer older than its install's binary starts its checks tool from
  the binary it runs from; where it can't, the round runs without the tool and says why
  ([more](#a-step-or-round-without-the-checks-tool)).
- **When a check fails, rule out the check itself first.** Run the same command by hand in
  the worker's clone. Look at its toolchain ([above](#a-worker-that-cant-build)), its time
  limit (`timed out after 1800s`) and whether the same commit passes CI, before you change
  the code.

## Reaching the web UI remotely

The web UI listens on `127.0.0.1` only. From another device, reach it through a private
tunnel and allow the tunnel's host name (see
[Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)):
**Settings** › **Remote access (Dev Tunnel)** on this computer, or
`proofkin ui tunnel setup|start|check --profile boss`, sets one up, hosts it and checks it.

| Message | Cause | What to do |
| --- | --- | --- |
| The Remote access card says **devtunnel not installed** or **Not signed in to Dev Tunnels** | The agent can't run `devtunnel`, or `devtunnel user show` says it isn't signed in. | Run the commands the card shows on the agent's computer (such as `devtunnel user login -g`), then **Check again**. Proofkin never signs in for you. `PROOFKIN_DEVTUNNEL` names another program. |
| `Set up needs first: A GitHub app ...` | The tunnel's host needs the GitHub sign-in, and the profile has no OAuth app for it, or no account that may sign in. | Run the command it gives (`proofkin ui github-app <CLIENT-ID> --profile boss`, or `proofkin ui github-users add <LOGIN> --profile boss`), then **Set up** again. |
| `Remote access is set up only on this computer ...` | The Remote access actions answer only at `127.0.0.1` with the agent's link, never through an allowed host or a proxy. | Use the card on the agent's computer, or `proofkin ui tunnel … --profile boss` there. |
| The card says **Running · check failed**, or the feed `the Dev Tunnel ... failed its check` | A part of the end-to-end check failed: each part's line says why (the relay refused the connect token, the tunnel isn't hosted, or the port rewrites the `Host` header). | Fix what the part says, then **Check now**. The host process's output is in `devtunnel-host.log` in the profile's folder. |
| The card says **Running · live stream wedged**, and the feed `the relay wedged its port (#1080)` | The page, the sign-in and MCP pass through the tunnel, but its live stream gets no answer: the relay wedged the port (see the **Live updates delayed** row). | **Replace** on the card, or `proofkin ui tunnel replace --yes --profile boss`: a new private tunnel and host replace the old ones, which are deleted. Open the new address it shows. |
| `403` with `forbidden host` | The request names a host that isn't this computer's own address or an allowed host. | `proofkin ui hosts add <HOST> --profile boss`, or **This agent** › **Web UI**. `proofkin ui hosts list --profile boss` shows the allowed hosts. A host is one exact name, with its port only if you gave one. |
| `The web UI at <host> needs a GitHub sign-in, and profile 'boss' has no GitHub client ID for it yet. ...` | The host needs a GitHub sign-in, and the profile has no OAuth app for it. | Register a GitHub OAuth app with **Enable Device Flow**, then `proofkin ui github-app <CLIENT_ID> --profile boss`. Or add the host with `--no-github-sign-in` to have it take the link alone. |
| `At <host>, sign in with GitHub: the agent's link alone doesn't open the web UI here.` | The link's token doesn't open a host that needs a GitHub sign-in. | Sign in with GitHub on the page, as an allowed account (`proofkin ui github-users list --profile boss`). |
| The page stays on **Connecting…**, with **Connected peers** empty and **Plans** on **Loading…** | The page opens once its live stream's headers arrive, and a proxy that holds a response's headers until its first body chunk (a Dev Tunnel's relay does) held them until the first event: up to 15 seconds, or longer when nothing happens. | Upgrade the agent. Every live stream now sends a first message as soon as it opens (the comment `: open` and `retry: 3000`), so the proxy passes the headers on and the page opens at once. |
| The status pill says **Live updates delayed: refreshing every 10 s** | The live stream hasn't opened within 5 seconds, or sent nothing, not even its keepalive, for 30 seconds. The page reads the state every 10 seconds while the tab is shown and tries a new stream every 30 seconds. Through a Dev Tunnel that keeps saying so, the tunnel's port is likely wedged: its relay stops passing that port's streams on ([microsoft/dev-tunnels#518](https://github.com/microsoft/dev-tunnels/issues/518)), and restarting the host or re-creating the port doesn't help. In the tab's developer tools (**Network**), `GET /api/state` answers but `GET /api/events` stays pending with no response headers. | Make a new tunnel (or a new port), then `proofkin ui hosts add <NEW_HOST> --profile boss` and `proofkin ui hosts remove <OLD_HOST> --profile boss`, and open the new address; for a tunnel set up under **Settings** › **Remote access**, **Replace** does it. Each open tab uses about 5 to 7 KB/s of the tunnel's monthly allowance (5 GB a month per user), so close tabs you don't use; the agent ends each live stream after 10 minutes (`PROOFKIN_UI_STREAM_SECS`) and an open page reopens it, so a closed tab's stream stops within that time. |
| Through a Dev Tunnel the page says **Connecting…** and never asks for the GitHub sign-in (older versions) | The tunnel's port rewrites the `Host` and `Origin` headers to `localhost` (a Dev Tunnel's default), so the tab looked like one on the agent's computer and waited for the link ([#993](https://github.com/mcbelton/proofkin/issues/993)); this version refuses the page instead (the next row). | On the agent's computer: `devtunnel port update <tunnel> -p <port> --host-header unchanged --origin-header unchanged` (`devtunnel list` shows the tunnel; the port is the web UI's, such as 7420), then reload the page. |
| `403` page or `{"error": "This tunnel forwards the page as localhost. Run: devtunnel port update <tunnel> -p <port> --host-header unchanged --origin-header unchanged, then reload."}`, and the feed's `The web UI refused a tab forwarded for <host>: ...` | The same rewrite: a request with a forwarding header (`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`, `X-Real-IP`) whose `Host` isn't the host it was forwarded for. A proxy that names no forwarded host, or several that disagree, is refused the same way. | Run the `devtunnel port update` command the message gives, then reload. New tunnels: create the port with `--protocol http --host-header unchanged --origin-header unchanged` (see [Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)). |
| A button stays busy and then says **The request took longer than 15 seconds** or **The draft took longer than 10 minutes**. | The page stopped waiting. It can't tell whether the browser was waiting for a connection or the agent was still working ([#2020](https://github.com/mcbelton/proofkin/issues/2020), [#3496](https://github.com/mcbelton/proofkin/issues/3496)). | Check whether the change took effect before trying again. |

MCP (`/mcp`), A2A (`/a2a`) and the agent card (`/.well-known/agent-card.json`) answer only
at this computer's own address (`127.0.0.1:<port>` or `localhost:<port>`), never at an
allowed host and never to a request a proxy forwarded: there they get `forbidden host` too.
Connect other agents from the same computer.
A refused request that sends a body of up to 64 KB has its body read before the `403`, so a
proxy that passes the body on after the headers still gets the answer rather than a reset
connection (#2977).

## Install, sign-in and connection errors

This section covers install, upgrade, sign-in and connection errors. For plan steps, resumes,
pull requests, workers that can't build, slow builds and plan check messages, start at
[Where to look first](#where-to-look-first).

| Symptom | Fix |
| --- | --- |
| `this proofkin was built from source` | Update it the way you built it, or use the [installer](install.md) to switch to a release binary. |
| `vX.Y.Z has no SHA256SUMS` | This older release can't be checked by `--upgrade`. If you need that version, use the [installer](install.md). |
| `vX.Y.Z has no attestation of who built it (ATTESTATIONS.jsonl)` | The release (or a mirror's copy of it) doesn't carry its release workflow's attestation, so upgrades refuse it. If it's an older release published before releases were attested, `proofkin --upgrade-unattested X.Y.Z` installs it after checking its `SHA256SUMS`; agents don't. A mirror must copy `ATTESTATIONS.jsonl` with the archives. See [who built a release](install.md). |
| `vX.Y.Z's attestation doesn't show that owner/name's release workflow built it` | The attestation names another repository, workflow or tag, or doesn't verify with Sigstore's keys, so nothing was installed. A mirror's archives must be the original release's, with its attestations; anything else is not that repository's build. |
| `vX.Y.Z's attestation names owner/name's release workflow, but this proofkin can't check it` | The attestation is from a transparency log, certificate authority or timestamp authority, or in a bundle format, newer than this binary knows, as after Sigstore rotates a key or changes how it logs. Nothing was installed. Install vX.Y.Z on that machine with the installer (`.\install.ps1 -Version vX.Y.Z`, or `PROOFKIN_VERSION=vX.Y.Z sh install.sh`); `proofkin --upgrade` works again after that. See [when Sigstore changes](install.md). |
| `this agent's owner pinned it to vX.Y.Z or older` | The agent's owner limited the releases a boss may ask it to install. Its owner can raise or remove the pin with `proofkin plans upgrade-pin <version>\|off --profile P`. |
| `GitHub's limit on requests without a token from this network is used up` | Every machine behind the same public IP address shares GitHub's 60 lookups an hour without a token. Sign in the GitHub CLI (`gh auth login`, with `gh` on `PATH`) as the user that upgrades, or set `GH_TOKEN`, then try again; or wait until the time it gives. See [the upgrade's tokens](install.md). |
| `... is being upgraded by another proofkin process; try again` | Another proofkin process, such as another agent of the same install, was installing a release there. A boss's ask is retried as [After a deploy or upgrade](#after-a-deploy-or-upgrade) says. If `proofkin --upgrade` said it, run it again once the other install has finished. |
| `GitHub refused the GitHub CLI's token` | Its sign-in expired or was revoked: run `gh auth login` again (check with `gh auth status`), or set `GH_TOKEN`. |
| `can't replace ...` | Make sure you can write to the folder containing the real executable, or use the [installer](install.md) to install into a folder you own. |
| `cargo` / `rustc` is not recognized | The terminal was opened before Rust was installed. VS Code terminals keep VS Code's old `PATH`, so **fully quit and reopen VS Code** (a new terminal tab is not enough), or use `.\scripts\p2p.ps1`, which reloads `PATH` itself. |
| `error calling dlltool 'dlltool.exe': program not found` | GNU toolchain without MinGW-w64: do Option A step 3 of [Rust toolchain](develop.md#option-a-gnu-toolchain--mingw-w64-recommended-no-visual-studio), then open a new terminal. |
| `linker 'link.exe' not found` | MSVC toolchain without Build Tools: do Option B step 1 of [Rust toolchain](develop.md#option-b-msvc-toolchain), or switch with `rustup default stable-x86_64-pc-windows-gnu` and use Option A. |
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
| `the GitHub CLI hasn't answered within 120 s; it may be renewing a sign-in, so it was left to finish: try again` | gh, or another agent's call to it, was still running ([when gh renews a sign-in](repository-accounts.md#when-gh-renews-a-sign-in)). Don't end gh: a renewal stopped halfway can sign the account out. Try again; if it stays, check the machine's network and run `gh auth status` once gh has ended. |
| `the GitHub account <user> can't use projects yet` | Its token lacks the `project` scope the tracker's board needs: **Grant access** on the Tracker card, or `proofkin github grant project --profile <p>`. |
| `Copilot rejected this profile's token` | The token is invalid, expired, or the account has no Copilot access. Sign in again with `auth login copilot`. |
| `Authorization error. Your credentials may be expired or invalid` (copilot) | GitHub refused the agent's Copilot token. With a sign-in from gh, the run was already tried on a new Copilot CLI with the token gh gives ([when gh renews a sign-in](repository-accounts.md#when-gh-renews-a-sign-in)), so sign in again with `gh auth login`; the next run uses it without a restart. With a token of the profile's own, run `proofkin auth login copilot --profile <profile>` and restart the agent. |
| Windows Firewall prompt on first run | Allow it for direct (faster) connections; if blocked, agents still connect through the relays. |
| `! refused connection from <id>` | That key is not on this profile's allowlist. If it should be: `proofkin peers allow <id> --profile <p> --name <n>`. |
| `<id> is not on the allowlist` when dialing | Allowlist the peer first; agents only dial allowlisted keys. |
| Peers never connect (`+ name` doesn't appear) | Both sides must allowlist each other; check `peers list` on both. Check `warning: no relay reachable` at startup: the network must allow outbound HTTPS to `*.iroh.link` (or UDP), or to the profile's own relays ([Enterprise networks and GitHub policies](internet-p2p.md#enterprise-networks-and-github-policies)). On an isolated LAN use `--network local`. |
| `does not accept tasks from <name> (not allowed to delegate)` | The worker's owner must allow you with `peers allow ... --delegate`. |
| `reached its limit of N tasks per hour` | Your agent sent the worker more tasks in the last hour than its owner allows you ([the hourly limit](internet-p2p.md#hourly-limit)). Wait, or the worker's owner raises it with `peers allow ... --delegate --tasks-per-hour M`. A plan step refused this way doesn't fail: it waits for the worker's hour, or goes to a member with room ([members' hourly limits](plans.md#plan-hourly-limit)). |
| `its model gets a shell, and <worker> has no PowerShell 7 that starts in the sandbox` | Do on that Windows machine what the message says, or wait while it says that Proofkin is bringing it there. The worker takes such tasks again once it has one, without a restart. Until then it takes only tasks whose model gets no shell, and squad steps go to other members ([where steps with a shell go](plans.md#plan-powershell), [what each reason means](#a-tool-a-models-shell-needs-is-missing)). |
| `reached its cap of N tasks a day on <worker>'s accounts` | The worker's owner capped what your tasks may use of its accounts (tasks, tokens or premium requests, per day or month). Wait until the day or month the message names, or ask the owner to raise the cap (`proofkin peers caps <you> ...`). |
| `GitHub's rate limit for <user>'s token is low` (or `ran out`) | The agent checks pull requests less often until the limit resets, then as before; nothing needs doing. If it happens often, fewer plans with pull requests at once, or another account for some of them, lower the calls ([GitHub's rate limits](accounts-and-profiles.md#github-rate-limits)). |
| `the agent's runtime stalled: its heartbeat hasn't moved for 30 s of awake time, since 2026-12-04 15:20:37` | The agent ran none of its tasks for that long (30 s, sometimes a few more) since that local time, so its peers, plans and web UI got no answer from it ([#855](https://github.com/mcbelton/proofkin/issues/855)). Time in standby doesn't count. It says so once per stall, on its standard error: in its terminal, in `service.log` in the profile folder for a [sign-in service](internet-p2p.md#running-an-agent-unattended), or in `agent.log` in a digital worker's profile folder. Give it a few minutes to say it recovered (next row). If it doesn't, [get a stack](#getting-a-stack-from-a-hung-agent) before you restart it, since a restart loses where it's stuck. Then stop it: Ctrl+C may not work while it's stalled, so close its terminal, or choose **End task** on its `proofkin.exe` in Task Manager (a sign-in service starts it again, and so does the owner's agent that runs a digital worker, after 5 s). Report the stall with the stacks and the lines around the message. |
| `the agent's runtime recovered: the stall lasted 1 min 36 s of awake time` | The agent runs its tasks again after the stall above; nothing needs restarting. A stall is still a bug: report it with both lines, and if it happens again, [get a stack](#getting-a-stack-from-a-hung-agent) while it lasts. |
| `the owner's agent closed this digital worker's input 30 s ago, and it hasn't stopped since: ending it` | In a digital worker's `agent.log`: its owner's agent stopped or ended, and the worker was stuck while it stopped, so it ended itself rather than run on without its owner ([Run by its owner](accounts-and-profiles.md#digital-workers)). Its owner's agent starts it again when it next starts, if it starts with it. If this keeps happening, report it with the lines before it. |
| `the stop of digital worker <name> gave up on its process` (or `its profile's lock`), and `'<name>' can't start again yet` | The worker's process, or another that uses its profile, didn't end in time ([Run by its owner](accounts-and-profiles.md#digital-workers)). The worker doesn't start while its profile may still be in use, so two copies never share it. Try again in a moment. If it still fails, find the worker's `proofkin` process: in Task Manager, under **Details**, the one whose command line (add the **Command line** column) has `--name <name>`. End that one, then start the worker. Don't go by `agent.pid` in the worker's profile folder alone: it tells of the last process that ran the worker, and once that has ended, its `pid` may be another program's. It is still the worker's only if its command line names the worker and it started at `started` (in seconds since 1970, UTC). |
| `digital worker <name> went offline 60 s ago, and its stop gave up on its connection: ending it` | In a digital worker's `agent.log`: its work was done, but its stop was stuck on what the message names (`its tasks`, `its connection` or `its process`), so it ended itself. Take it **Online** to start it again. If this keeps happening, report it with the lines before it. |
| A new digital worker runs, but never gets online for its owner | Before the fix for [#4663](https://github.com/mcbelton/proofkin/issues/4663), a worker created while its owner's agent listed its workers could get two keys: its owner allowlisted one, and it ran under the other. Its endpoint ID in its `agent.log` then isn't the one on its owner's allowlist. Update Proofkin, then stop the worker, delete it and create it again. |
| `export ordinal too large` when linking `iroh` (Windows GNU) | Keep the `[patch.crates-io]` entry for `vendor/iroh` in `Cargo.toml` (see [vendor/iroh/VENDORED.md](../vendor/iroh/VENDORED.md)). |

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
