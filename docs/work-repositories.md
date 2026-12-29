# Work repositories and company-managed machines

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

Issue [#2311](https://github.com/mcbelton/proofkin/issues/2311). A company may allow its code,
and what its people know from Microsoft 365, on machines it manages only. So each member tells
its bosses whether its machine is **company-managed**, and Proofkin keeps **work repositories**
and **Microsoft 365 content** off every member whose machine is **personal** or **not known to
be managed**. Personal and open-source work goes to every member as before, with no setting
needed ([below](#personal-and-open-source-work)).

## Is the machine company-managed?

Each agent finds out as it starts, and tells its bosses in its hello:

| Machine | The agent reads | Managed | Personal |
| --- | --- | --- | --- |
| Windows | `dsregcmd /status`, and when it isn't joined the MDM enrollments Windows keeps (`reg query HKLM\SOFTWARE\Microsoft\Enrollments /s`) | Entra joined (`AzureAdJoined`), domain joined (`DomainJoined`) or enrolled in mobile device management (MDM): an enrollment an MDM's server made, such as Intune's `MS DM Server` | Neither joined, Entra registered nor enrolled |
| macOS | `profiles status -type enrollment` | `MDM enrollment: Yes`, user approved or not | `MDM enrollment: No` |

Anywhere else the machine is **unknown**, as it is when the command fails, doesn't answer within
10 seconds or says nothing the agent can read. So is a Windows machine that is only Entra
*registered* (`WorkplaceJoined`: a work account added to it) and whose MDM enrollment Windows
doesn't list: `dsregcmd` names the account's MDM (`WorkplaceMdmUrl`) whenever its tenant enrolls
machines automatically, also on a personal machine whose owner didn't let it manage the machine,
so the owner says what it is. So a Linux machine, even a company's, is unknown
until its owner says what it is. A Microsoft Dev Box or Windows 365 Cloud PC joined to Entra ID,
as they usually are, is found managed with nothing set. An unknown machine tells its bosses
nothing of it, and counts as not managed for the work below. The commands that clone a
repository (`proofkin repo link`, `proofkin start`, `proofkin join`, `proofkin repo create` and
`proofkin repo connect`) find it out the same way when nothing is set. So do
`proofkin plan draft`, `proofkin schedule add` for a plan in a project and the backlog's plan
check when no UI runs, which may read the boss's
[copy of one](plan-conventions.md#where-the-drafter-finds-them).

**Its owner can say.** What the owner sets wins over what the agent finds out, both ways:

```powershell
proofkin agent device --profile alice               # what the agent tells its bosses, and how it knows
proofkin agent device managed --profile alice       # a company machine the agent can't read, such as a Linux one
proofkin agent device personal --profile alice      # your own laptop, though a work account is on it
proofkin agent device --clear --profile alice       # forget the setting: the agent finds out again
```

A running agent tells its bosses when it starts again. A digital worker runs on its owner's
machine and goes by its owner's setting where it sets none. Proofkin takes the owner's word, so
say `managed` only where it is so.

## Which Dev Box it is

A Microsoft Dev Box doesn't say on the machine which dev center, project and name its dev center
knows it by, so the agent can't find that out: only its owner names it.

```powershell
proofkin agent devbox --dev-center contoso-dc --project proofkin --name alice-box-1 --profile alice
proofkin agent devbox --profile alice               # shows it
proofkin agent devbox --clear --profile alice       # forgets it
```

The three names go together. Each is 3 to 63 letters, digits, `-`, `_` or `.`, starting with a
letter or a digit; anything else is refused and nothing changes. Waking a stopped Dev Box
([#886](https://github.com/mcbelton/proofkin/issues/886)) needs to know which one a member is:
the boss's owner turns it on for each member with `proofkin peers devbox-wake NAME on`, and
[Internet P2P](internet-p2p.md#waking-a-members-dev-box) says when the boss wakes it, how often, and
what the step's card says.

## What a member tells its bosses

The member's hello carries both, each with how the member knows it: `found` on the machine, or
`set` by its owner.

- Whether its machine is managed or personal goes to every boss. An unknown machine says
  nothing.
- Its Dev Box goes only to a boss that gets its machine's readings: your own bosses always,
  another person's only once the owner shares them (`proofkin peers machine-readings <name> on
  --profile P`, [Another person's peers](internet-p2p.md#another-persons-peers)). Another person's
  boss so learns whether the machine is managed, not which Dev Box it is.

The boss keeps what each allowlisted peer last told in its allowlist, so it knows while the
member is offline and after a restart, and forgets it when you remove the peer. A new hello
replaces the last: a member that changes its setting is believed again once its agent connects.
A member on an older release tells neither, so its boss holds it unknown, with no Dev Box, until
it upgrades (`proofkin peers upgrade <name> --profile boss`, or **Upgrade** on its card). The
boss goes by what the hello says and doesn't check it.

It shows in three places:

- **A peer's card** under **Connected peers**, in its **Details**: *Company-managed machine:
  found on the machine*, *Personal machine: set by its owner* or *Not known to be
  company-managed: its agent couldn't tell, or its release doesn't say*. A personal and an
  unknown machine add that work repositories and Microsoft 365 content stay off it, and an
  unknown one what to run there. Then its Dev Box: *Dev Box alice-box-1 in project proofkin of
  dev center contoso-dc: set by its owner*.
- **`GET /api/state`**: each peer's `device` (`management` and `source`) and `devbox`
  (`dev_center`, `project`, `name` and `source`), `null` when it told none
  ([more](troubleshooting.md#slow-work-and-overload)).
- **`proofkin doctor`**, for this machine: a `device` and a `devbox` line for each profile.

  ```text
    device  alice          managed, as dsregcmd /status says
    devbox  alice          alice-box-1 in project proofkin of dev center contoso-dc, as you set it
  ```

  A machine you set says so, with what the machine says beside it. An unknown one says why (the
  command says nothing it can read, didn't answer or failed, or the agent finds it out only on
  Windows and macOS) and the command that sets it, and a personal or unknown one that work
  repositories and Microsoft 365 content stay off it.

## What makes a repository a work repository

A repository is a work repository when it is connected with a work account:

- **A GitHub Enterprise host**: any GitHub host but github.com, such as a GHE.com host
  (`contoso.ghe.com`) or a GitHub Enterprise Server.
- **Azure Repos**: `dev.azure.com`, or an organization's `visualstudio.com`.
- **An account its owner marks as work.** On github.com an account can be your company's or
  your own, and Proofkin can't tell, so you say which: `proofkin github work LOGIN [--host H]
  --profile P`. A repository reached with it is a work repository: the account it was
  connected to ([Repository accounts](repository-accounts.md)) or, connected to none, the
  profile's own GitHub account on its host. A repository connected with a token names no
  account, and the token may be a marked account's, so it is a work repository as soon as any
  account on its host is marked as work; connect it with a gh auth account instead for its
  account to decide. `--host` is the profile's GitHub host unless you
  name another, and a digital worker goes by its owner's marks.

```powershell
proofkin github work alice-contoso --profile boss          # alice-contoso's repositories are work
proofkin github work alice-contoso --off --profile boss    # they aren't
proofkin github work --profile boss                        # the accounts marked
```

`proofkin github status` tags a marked account *work account*. Every other repository is
personal: one on github.com reached with an account you haven't marked, whatever it holds. When
what the owner keeps of its accounts can't be read, every repository counts as a work one until
it can, so the rule gets stricter, not looser.

## What stays on managed members

A work repository's folder goes only to members on managed machines, wherever it could go.

**It is never cloned on a personal or unknown member**, whatever asks for it: `proofkin repo link`,
`proofkin start`, `proofkin join` (before it sets anything up), a new repository
(`proofkin repo create`, **New repository**, or the new repository of From an idea) and
Connect a repository, on the machine itself and on a member whose agent is asked to clone it,
and Connect's own reading copy on your machine (below).
The clone is refused, saying what the repository is, why, and what the machine is; nothing is
cloned or shared. A managed machine clones it, and a personal one keeps cloning personal
repositories. A machine that joins knows no account of yours, so your invite (`proofkin invite
--share FOLDER=OWNER/REPO`) says which of its repositories your accounts make work ones, and
`proofkin join` holds those to the rule too.

**Connect leaves them out.** `proofkin repo connect <url> --squad S` (or `--worker`; so does
the web UI's Connect) clones a work repository only on members on managed machines. It names each
member it leaves out and why, a digital worker by this machine (what its owner set of it, else
what its agent found out) and a peer by what its hello last told, and for one not known to be
managed what to run there. The managed members go on, and the ones left out aren't asked, in the
clone stage or the stages after it (checks, skill, CI and plan), which name them again. When no
member is left, the stage is refused with these lines:

```text
dev.azure.com/acme/app/app is a work repository (it is on Azure Repos): only managed machines get it
builder: a personal machine, so it isn't cloned there: work repositories stay on managed machines
laptop: a machine not known to be managed, so it isn't cloned there: work repositories stay on managed machines; if it is company-managed, run `proofkin agent device managed` there and start its agent again (upgrading an older release), then Connect again
```

When only your peers on other machines have it, the stages after the clone read your own copy of
it on this machine, which a work repository gets only when this machine is managed: on a personal
or unknown one those stages are refused, saying why, and nothing is cloned here.

**Squad placement skips them.** A squad or `#any` step in a work repository's folder, and a task
you send to a squad (the web UI's, or the terminal's `/delegate #squad`), skips a member on a
machine that isn't managed, judging the folder by your work accounts either way. The step's card
says who it skipped and why:

*on devbox2: belton-devbox-ai skipped: a personal machine; work repositories stay on managed
machines*

It says *a machine not known to be managed* for an unknown one. While no online member of the
squad on a managed machine can take it, the step waits at the boss (*waiting for a member of
#devs on a managed machine: …*) and goes on by itself once one can.

**The plan check refuses a pinned step.** A step pinned to such a member (`@peer:folder`), with
`or #squad` or without, is an error before the plan starts: the fallback doesn't help, as the
pinned member is still refused. So is a squad step once none of its online members that can run
it is on a managed machine. A pinned step that reaches its turn anyway fails, saying why.

**Its results stay there too.** A step given the results of a step in a work repository's
folder, directly or through other steps, is held back the same way whatever its own folder (the
data folder, a personal repository's, or none), and so is a sign-off (`approve @peer`) of them,
which shows its approver those results and their files. Placement skips such members for it,
the plan check refuses it pinned to one (*…, and the step is given the results of step 'build'
in folder 'app', a work repository's (…): work repositories stay on managed machines*), and a
sign-off asked of one fails, saying why.

**Its issues stay there too.** A step or sign-off whose task gets the text of a work
repository's issue, the one it works on (`issue=#N`) or one of the plan's issues its words only
name (`#N`), with that issue's comments, is held back the same way, and so is one given the
results of such a step, which may tell the issue
([#4430](https://github.com/mcbelton/proofkin/issues/4430)). Placement skips such members for it,
and one pinned to such a member, or a sign-off asked of one, fails, saying why. In a tracked
plan, the plan check says so before the run starts (*…, and the step is given the text of issue
acme/app#497, a work repository's (…): work repositories stay on managed machines*). An
untracked plan (`track: off`) gives no step the issue's text, but the steps' own words may tell
it, so in one that names a work repository's issue every step and sign-off is held back the same
way (*…, and the step is given words that may tell of issue acme/app#497, …*). So is every one
in a plan that works on such an issue itself (`track: corp.ghe.com/acme/app#497`), which splits
it in its steps' own words. The plan check tells an
issue's host as [the plan's project](plans.md#projects-an-app-of-several-repositories) does, so
github.com's issue of the same name and number goes to every member.

**Pull request reviews and approvals.** A work repository's pull request is reviewed and
approved only by peers on managed machines: the boss asks no other peer, though it offers
reviews or approvals of the repository, whether the boss would have picked it by itself or the
step's `reviewers=` names it, and asks a managed one instead when one offers. The step's card
names each peer it left out: *belton-devbox-ai skipped: a personal machine; work repositories
stay on managed machines*.

**Tasks sent by hand.** A task you send to a named peer in a work repository's folder (from the
web UI, another agent's delegation over MCP or A2A, or the terminal's `/delegate @peer`) is
refused before anything is sent when that peer's machine isn't managed, saying why; one sent to
the first peer that serves (the web UI's auto, a delegation that names no peer, `/delegate`
alone) goes only to a peer on a managed machine. And a member whose machine isn't managed
refuses a task in a folder that holds a work repository's clone itself, whatever sent it.

The folder is the repository its member reports for it (a linked repository), judged by the
boss's own accounts, so a clone made before this rule is held off the same way: no step goes
to it, though its files stay where they are.

## Microsoft 365 content

Work IQ and other Microsoft 365 content never go to a member whose machine is personal or not
known to be managed, even one granted its labels (`proofkin peers allow --m365`, [Work
IQ](work-iq.md#4-data-boundary)) and even one of your own digital workers. A step carries it when
it:

- has `workiq=`, or runs after a `workiq=` or `@workiq` step, directly or through other steps;
- reads Microsoft 365 through its folder's Work IQ server (`mcp=workiq`), or runs after such a
  step;
- holds Microsoft 365 labels: it uses a `context=` topic made from Work IQ results, or follows a
  step whose result held some;
- continues from work that holds them, as a resumed step does from the work an earlier try kept.

Such work is held back as a work repository's folder is:

- **Squad placement skips such members for it**, the card saying why: *on devbox2:
  belton-devbox-ai skipped: a personal machine; Microsoft 365 content stays on managed
  machines*. So does a task you send to a squad that asks for Work IQ (`mcp=workiq`), or whose
  attachments hold Microsoft 365 content.
- **The plan check refuses it pinned to one**, with a fallback squad or not, and a squad step
  once none of its online members that can run it is on a managed machine. A pinned step that
  reaches its turn anyway fails, saying why.
- **A sign-off** (`approve @peer`) that shows such content fails when its approver's machine
  isn't managed.
- **An attachment** that holds Microsoft 365 content (a document, a knowledge topic or a linked
  page) refuses the message before anything is sent to a peer on such a machine, even one whose
  grant covers its labels: *document Plan.docx holds Microsoft 365 content, and devbox2, which
  would run this, is a personal machine: Microsoft 365 content stays on managed machines. Send
  the message without it, or to a peer on a managed machine*. Sent to a squad, the message skips
  such members instead, as above, and goes to one on a managed machine; while none is online it
  is refused (*waiting for a member of #devs on a managed machine: …*). Attachments that hold
  none go as before.
- **A member's own Work IQ.** A member whose machine isn't managed, as its hello tells, serves
  its Work IQ to no peer's task: one that asks for its folder's Work IQ server, from its owner's
  own boss or from a peer granted `--m365-tools`, a plan's step or a task sent by hand, is
  refused before its model runs: *MCP server 'workiq' in 'app' is Work IQ, and devbox2 is a
  personal machine: Microsoft 365 content stays on managed machines*.

The `@workiq` step itself runs on the plan's own agent and goes to no peer.

## Personal and open-source work

A member on a personal machine needs no setting to do personal and open-source work. A
repository on github.com reached with an account you haven't marked is personal, and goes to
every member as before: it is cloned on a personal or unknown member, squad placement puts its
steps on any member, and the plan check passes a step pinned to one. So do the data folder,
folders with no repository, and steps that carry no Microsoft 365 content. Only a work
repository's folder, what its steps pass on, and Microsoft 365 content are held back.

The other way round, a member that is **unknown** is held back from work too. That is every
member on Linux, whose agent can't find out, and every member on a release from before this
rule, which tells nothing. A fleet of company Linux machines needs `proofkin agent device
managed` on each machine once, and older members need an upgrade.

## When a machine is managed and Proofkin says it isn't

1. On that machine, run `proofkin agent device managed --profile P`. A digital worker follows
   its owner's profile.
2. Start its agent again, so it tells its bosses. A member on an older release needs an upgrade
   instead (`proofkin peers upgrade <name> --profile boss`).
3. Check its card under **Connected peers**: its **Details** now say *Company-managed machine:
   set by its owner*.
4. Run what was refused again: Connect again, or resume the run.

If a repository is a work repository that shouldn't be, because its account is marked as work
by mistake, `proofkin github work LOGIN --off` unmarks it.

## What it doesn't cover

- **A clone made before this rule** stays where it is: nothing deletes it. The boss keeps steps
  and tasks in that folder from going to that member, and the member refuses them itself.
- **Your own Work IQ in a chat question** to your own digital worker, once you turn its Work IQ
  on, is read on your own machine, where the worker runs, as you read it there: the rule is about
  what goes to members.
- **What a member says about itself.** The boss goes by the hello, as it does for a member's
  operating system.

## Messages

[What the messages mean](troubleshooting.md#what-the-messages-mean) and [Plan check
messages](troubleshooting.md#plan-check-messages) say what each skip and refusal means and what
to do.

## Tests

Claims in `evidence/claims/2311-device-facts.json`, `evidence/claims/2311-work-stays-managed.json`,
`evidence/claims/2311-work-results-reviews-and-hand-tasks.json`
and `evidence/claims/2311-device-shown.json`:

- What a member finds out and tells: `lib::device::dsregcmd_joined_is_managed`,
  `lib::device::dsregcmd_mdm_enrolled_is_managed`,
  `lib::device::dsregcmd_registered_alone_is_unknown`, `lib::device::dsregcmd_not_joined_is_personal`,
  `lib::device::profiles_enrolled_is_managed`, `lib::device::profiles_not_enrolled_is_personal`,
  `lib::device::device_unknown_elsewhere`, `lib::device::device_setting_wins_over_detection`,
  `agents::hello_tells_boss_device_managed`, `agents::hello_tells_boss_member_devbox`,
  `agents::old_hello_leaves_member_unknown`, `agents::agent_devbox_sets_member_devbox`,
  `lib::protocol::hello_with_addresses_round_trips` and
  `lib::trust::the_allowlist_keeps_what_a_peer_last_told_of_its_machine_until_it_leaves`
  (DEVICE-FACTS-2311-1 to 4, DEVBOX-FACTS-886-1 and 2).
- What a work repository is, and where it stays:
  `lib::work_guard::work_repo_from_ghe_host`, `lib::work_guard::work_repo_from_azure_repos`,
  `lib::work_guard::work_repo_from_account_marked_work`,
  `lib::repo_connect::member::work_folder_not_cloned_on_personal_or_unknown_member`,
  `lib::join::join_refuses_a_work_repo_only_its_inviter_marks`,
  `lib::repo_connect::member::repo_connect_leaves_out_personal_member`,
  `agents::placement_skips_personal_member_for_work_folder`,
  `agents::placement_keeps_personal_member_for_personal_repo`,
  `agents::squad_task_skips_personal_member_for_marked_work_repo` and
  `lib::plan::managed::plan_check_refuses_work_step_pinned_to_personal_member`
  (WORK-STAYS-MANAGED-2311-1 to 5).
- What a work repository's results, pull requests and hand-sent tasks go to:
  `lib::plan::managed::plan_check_refuses_work_results_pinned_to_personal_member`,
  `agents::work_results_not_sent_to_personal_member`,
  `lib::plan::peer_reviews::a_personal_member_offering_reviews_of_a_work_repository_isnt_asked`,
  `lib::plan::peer_approvals::a_personal_member_approving_a_work_repository_isnt_asked`,
  `ui::the_pull_request_card_shows_its_peer_reviewer_and_the_reviews_state`,
  `ui::the_pull_request_card_says_who_approves_what_and_the_state` and
  `agents::hand_task_in_work_folder_not_sent_to_personal_member`
  (WORK-STAYS-MANAGED-2311-7 to 9).
- Microsoft 365 content: `agents::m365_work_not_sent_to_personal_member`,
  `lib::plan::managed::plan_check_refuses_m365_step_pinned_to_personal_member`,
  `lib::plan::managed::plan_check_refuses_work_iq_step_pinned_to_personal_member`,
  `agents::squad_task_with_work_iq_skips_personal_member`,
  `ui::squad_task_with_m365_attachment_skips_personal_member`,
  `workiq_gateway::a_member_not_on_a_managed_machine_serves_no_work_iq` and
  `lib::attachments::a_peer_gets_no_topic_beyond_its_scope_nor_a_label_beyond_its_grant`
  (WORK-STAYS-MANAGED-2311-6).
- What the member card and `doctor` show: `ui::ui_member_card_shows_device_and_devbox` and
  `lib::setup::doctor_shows_device_and_devbox` (DEVICE-SHOWN-2311-1 and 2).
