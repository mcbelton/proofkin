# Azure DevOps

Proofkin works on a repository in Azure DevOps (Azure Repos) as it does on one on GitHub
(issue #1396): [Connect a repository](connect-repository.md) clones it on your digital workers
and takes it through the same stages, pull request steps push their branch and open, follow and
answer their pull request, and the boss merges it. This page says which account it uses, what
that account may need to do, how Proofkin waits for the repository's branch policies, how it
follows the repository's Azure Pipelines as its pull requests' CI, and how it tracks runs in
the project's [Azure Boards](#azure-boards).
[Azure Repos](azure-repos.md) has the details of each call.

[Use Proofkin on your repository in 10 minutes](get-started.md) walks through connecting one.

## What to install

Everything goes through the Azure CLI, with its `azure-devops` extension:

```powershell
winget install Microsoft.AzureCLI          # or see learn.microsoft.com/cli/azure
az extension add --name azure-devops
```

Install it where your agent and its digital workers run. `PROOFKIN_AZ` names another `az`
program.

## The account

A repository on Azure DevOps uses one account for everything Proofkin does there: the clone,
pushes, pull requests, their threads and the boss's merge. The account of the first one
connected in a project also makes the work items of runs tracked in the project's
[Azure Boards](#azure-boards), and reads the work items you draft plans for. You pick the
account when you connect the repository (see [Repository accounts](repository-accounts.md)):

- **az login**: the account the Azure CLI signed in on this computer. Sign in with `az login`
  (add `--allow-no-subscriptions` when the account has no Azure subscription, and
  `--tenant <tenant>` for the Microsoft Entra tenant the organization is connected to).
  az keeps its sign-in: Proofkin checks that az is still signed in as that user
  (`az account show`) and asks az for an Azure DevOps token each time it uses it. It keeps no
  token itself. When az isn't signed in, Connect a repository says to run `az login`.
- **An Azure DevOps token**: a personal access token you give. It goes to the OS credential
  store (Windows Credential Manager, macOS Keychain, Linux Secret Service), never to the
  profile's files, and reaches az in `AZURE_DEVOPS_EXT_PAT`, never on its command line. A
  profile that keeps its secrets in files can't keep one: use az login.

Before it keeps an account, Proofkin asks Azure DevOps for the repository with it
(`az repos show`). When it can't see it, nothing is kept, and the error says whether Azure
DevOps refused the sign-in or token, the repository can't be seen, or az lacks its
`azure-devops` extension. That check can't tell whether the account may push: a push Azure
DevOps refuses says so.

In the web UI, **Connect a repository** (on **Settings** › **GitHub**) offers both once you
give an Azure DevOps URL. In a terminal:

```powershell
proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --az-user alice@example.com --profile me
proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --token --profile me
```

The boss merges with the account its owner connected the repository to: when the boss is
another person's agent, they connect the repository on their profile too.

## The permissions it needs

The account needs the **Basic** access level in the organization (Stakeholder access can't use
Azure Repos) and these permissions on the repository, in **Project settings** › **Repositories**
› the repository › **Security**. Members of the project's **Contributors** group have them all
by default.

| What Proofkin does | Repository permission | Token scope |
| --- | --- | --- |
| Clone and fetch the repository, read a pull request, its threads and its branch policies' evaluations | Read | Code (Read) |
| Push a task branch (`p2p/...`): new, then with the fixes and base merges of later rounds | Create branch, Contribute | Code (Read & write) |
| Open a pull request, update it (mark a draft ready) and add its reviewers | Contribute to pull requests | Code (Read & write) |
| Answer its review threads, resolve those it fixed, and comment (such as the signed record of the folder's checks) | Contribute to pull requests | Code (Read & write) |
| Set Proofkin's own `proofkin` status on the pull request's head | Contribute | Code (Status) |
| Merge it (the boss completes the pull request) | Contribute to pull requests, and Contribute on its target branch | Code (Read & write) |

A token without Code (Status) works: the step says once that it couldn't set the `proofkin`
status, and goes on.

Proofkin doesn't need, and never uses, **Force push**, **Bypass policies when pushing** or
**Bypass policies when completing pull requests**: it pushes a branch only where it left it,
and completes a pull request only once its blocking policies pass. It doesn't delete the
source branch when it merges, and doesn't vote on pull requests.

### For Azure Pipelines

Following the pull requests' CI ([Azure Pipelines as CI](#azure-pipelines-as-ci)), and
Connect a repository's CI stage, also use the repository's pipelines. Set these permissions on
the pipelines the repository's build validations run, in **Pipelines** › the pipeline › **⋮** ›
**Manage security** (or on all of them, in **Pipelines** › **⋮** › **Manage security**).
Members of the project's **Contributors** group have them all by default; its **Readers** can't
queue a run.

| What Proofkin does | Permission | Token scope |
| --- | --- | --- |
| Read a pull request's build validation runs: which build ran on its head, and its result (its branch policies' evaluations) | Read, on the repository | Code (Read) |
| Find the pipelines that build the repository (Connect a repository's CI stage: `az pipelines list`, `az pipelines show`) | View build pipeline | Build (Read) |
| Read a failed run: its timeline and its failed tasks' logs, for the CI-fix round | View builds | Build (Read) |
| Queue a build validation that didn't start on the head again (`az repos pr policy queue`) | Queue builds | Build (Read & execute), and Code (Read & write) |

The builds themselves run as the pipeline's build service, not as this account. Proofkin never
changes a pipeline's settings or the branch policies.

Without one of them, Proofkin says what Azure DevOps answered, and goes on as far as it can:

- Without **View build pipeline**, the CI stage says why it couldn't list the pipelines, and
  still names the pipeline YAML in the clone.
- Without **View builds**, a CI-fix round can't read the failed run's log: the round fails with
  Azure DevOps' answer, and changes nothing.
- Without **Queue builds**, the step says it couldn't queue CI again, and waits for the build
  validation to run, or for you.

### For Azure Boards

Tracking runs in the project's [Azure Boards](#azure-boards) also needs **View work items in
this node** and **Edit work items in this node** on the project's area path (token scope Work
Items (Read & write)), and drafting a plan for one of its work items needs the first (Work Items
(Read)): see [The account and its permissions](#the-account-and-its-permissions). On Azure Repos,
a pull request step of such a run links its pull request to its Task with the repository's
account, which needs both of them there too
([Linking pull requests to their Tasks](#linking-pull-requests-to-their-tasks)).

## Branch policies

The repository's branch policies apply to Proofkin's pull requests as to anyone's. Once Azure
DevOps says it can merge a pull request, Proofkin reads its policies' evaluations
(`az repos pr policy list`):

- Only **required** (blocking) policies count, as when Azure DevOps completes a pull request.
  Optional, disabled and deleted ones hold nothing.
- A policy passes once it approved the pull request, or doesn't apply to it.
- It still evaluates the pull request while a build is queued or running, a build's result
  expired, or reviewers haven't approved yet.
- It rejected the pull request after a failed build, or a reviewer who rejected it.

That covers **Require a minimum number of reviewers** and **Automatically included
reviewers** (required reviewers), **Build validation**, and the others, such as **Check for
comment resolution**, **Check for linked work items** and required status checks. Proofkin
doesn't vote, so it never counts as a reviewer of its own pull requests. A pull request step of
a run tracked in Azure Boards links its pull request to its Task, so **Check for linked work
items** passes ([Linking pull requests to their Tasks](#linking-pull-requests-to-their-tasks));
another pull request waits for a person to link a work item.

### Pull request steps

A step follows its pull request (see
[pull request steps](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)):

- While a required policy still evaluates it, the step's card says it is **waiting for Azure
  DevOps' branch policies to pass**, and asks again on its next poll. It doesn't report the
  pull request ready to merge.
- Once one rejected it, the step's card says it is **waiting for a rejected Azure DevOps
  branch policy to pass**: a person fixes what it rejected (a failed build) or changes their
  vote.
- Of a run tracked in Azure Boards, the step links its pull request to its Task once it is open,
  and again if the link goes missing. While it can't, its card says why.
- When Azure DevOps reports conflicts, the step merges the base in, as on GitHub. A draft is
  marked ready once Azure DevOps says it can be merged.

A pull request's blocking build validations are its CI: the step waits for them as for GitHub's
checks (see [Azure Pipelines as CI](#azure-pipelines-as-ci)).

### The boss's merge

Before it merges, the boss checks again, with the repository's account, that the pull request
is active, at the head the step reported ready, from the step's branch, not a draft, mergeable,
without an open review thread, and that every required policy passed:

- While one still evaluates it, the boss asks again, as long as it waits for checks on GitHub.
  If they don't pass in that time, it names them and leaves the pull request to its owner.
- Once one rejected it, it names it and leaves the pull request to its owner.
- Once they all pass, it completes the pull request at that head, with a merge commit. Azure
  DevOps refuses when the head moved meanwhile, and the boss never bypasses a policy. Its
  merge record, and its comment on the pull request, name the Azure DevOps account.

## Azure Pipelines as CI

A pull request's **Build validation** policies queue Azure Pipelines runs on it. Its blocking
ones are its CI (issue #1396, part 3), as GitHub's checks are a GitHub pull request's.
[Azure Repos](azure-repos.md#azure-pipelines) has the details of each call, and
[The permissions it needs](#for-azure-pipelines) what the account may need.

### Build validation runs are the pull request's checks

- Each blocking build validation is a check. CI started on the head once each has a build
  for it. It is pending while one is queued or running, failing once one failed, and passing
  once each passed.
- The step's card says so, and the step reports the pull request ready only once they all
  passed. The boss then merges it on them, without the folder's checks.
- Optional and not applicable build validations aren't checks.
- A pull request no build validation applies to has no CI: once its policies pass, a step
  reports it ready only when the folder lets the boss merge on its checks
  (`proofkin share pull-requests <folder> --merge-without-ci`). Its agent then runs the
  folder's checks on the head merged with its base, and attaches their signed record to the
  pull request ([Repositories without CI](../README.md#repositories-without-ci)).

### A failed run's log in the CI-fix round

A failed build is a failed check: a CI-fix round fixes it, as it fixes a failed GitHub Actions
job, and pushes its fix with the repository's account.

- The round names the build by its policy's name (such as `Build (CI)`), and reads the logs of
  the run's failed tasks, in the order they ran, as its timeline lists them. A job that failed
  without a failed task gives its own log. `az pipelines` has no command for a run's logs, so
  it asks through `az devops invoke`.
- The model sees each line after its task's name, redacted: the whole log up to 400 lines,
  else the same excerpt as of a GitHub Actions job's log, its first errors and its last 200
  lines ([a long log](ci-fix-logs.md#a-long-log)). Tasks that passed add nothing.
- The round saves the whole log, redacted, in its worktree as `.proofkin-tmp/ci/<check>.log`
  for the model to search, as it saves a GitHub Actions job's
  ([the saved log](ci-fix-logs.md#the-whole-log-saved-for-the-model)). It reads no artifacts
  of the build.
- The model has no `az` and no Azure DevOps credentials, and its prompt says so: the log and
  the saved file are everything Proofkin read from CI
  ([what the model is told](ci-fix-logs.md#what-the-model-is-told-about-ci)).
- The round asks again on an error, or while the timeline names no failed task's log yet, up to
  5 times over 10 minutes. The round's report says it read the failed build's log.
- Unlike a GitHub Actions job, a run isn't re-run for the host's reasons: every failure goes to
  the model.

### Restarting a run that didn't start

A build validation that didn't run on the head is CI that didn't start, as on GitHub
([When a pull request's CI doesn't start](ci-start.md#on-azure-repos)):

- at once, when Azure DevOps couldn't queue its build, its last build's result expired, or it
  is queued only by hand;
- once 10 minutes passed after the step first saw the head, when no build of it was queued.

The step's card, and the boss's feed, name each such build and why. The step queues them again
(`az repos pr policy queue`, by their policy evaluations), without a commit, and gives what it
queued the same 10 minutes to start before it queues it again: at most twice in a row on a
head; then it waits for you. **Run CI again** on the step's card queues them at once.
None of this counts as a CI failure: no CI-fix round runs and no attempt is spent.

## Azure Boards

A run can be tracked in an Azure DevOps project's Azure Boards (issue #1891) instead of in a
GitHub repository's issues: the run gets a work item there, or works on one you name
([A work item you name](#a-work-item-you-name)), and each step a Task under it whose state
follows the step, and to which a pull request step's pull request is linked
([Linking pull requests to their Tasks](#linking-pull-requests-to-their-tasks)). A model can
also draft a plan for a work item there
([Drafting a plan for a work item](#drafting-a-plan-for-a-work-item)). Proofkin reads, makes
and changes them through the Azure CLI (`az boards work-item`, and `az devops invoke` to read
the process's work item types and their states, and a work item's comments), with the account
of a repository you connected in that project
([The account and its permissions](#the-account-and-its-permissions)). What it writes there
goes to az in files, never on its command line.

### Tracking a run there

- **In a plan**, `tracker: ado:<organization>/<project>` tracks its run in that project's Azure
  Boards, even without a tracker link:

  ```text
  tracker: ado:acme/shop
  about: Export orders as CSV
  api @alice:shop verify=test Add the CSV export endpoint
  ship after api pr @alice:shop
  ```

- **On an existing work item**, `track: ado:<organization>/<project>#N` names a work item of
  the project, and tracks the run in that project as `tracker:` does: the run works on that work
  item rather than making one ([A work item you name](#a-work-item-you-name)):

  ```text
  track: ado:acme/shop#42
  api @alice:shop verify=test Add the CSV export endpoint
  ship after api pr @alice:shop
  ```

- **A tracker link** to the project tracks the runs of plans that name no tracker, as a linked
  GitHub repository does. In the web UI, **Link** (or **Change**) on the **Tracker** card
  (**Settings** › **GitHub and the tracker**) takes `ado:organization/project` where it asks
  for a repository, without a GitHub sign-in. In a terminal:

  ```powershell
  proofkin tracker link ado:acme/shop --profile me
  proofkin tracker link ado:acme/private-work --for tasks --profile me   # for kind: task plans
  ```

  Before it keeps the link, Proofkin reads the project with the account: the type of a run's
  work item (the process's backlog type, unless you name one), and the states of that type and
  of Task. When it can't, nothing is kept, and the error says why. That check only reads:
  whether the account may write work items shows when a run starts
  ([Without the permission](#without-the-permission)). It prints what it linked:

  ```text
  profile 'me' tracks its plan runs in Azure Boards
  work items: Azure DevOps project ado:acme/shop (https://dev.azure.com/acme/shop/_boards), as az login account alice@example.com
  a run's work item: User Story (the process's backlog type), with a Task per step
  plan details: steps' instructions on their Tasks
  ```

- The main tracker, and the one for tasks, each link a GitHub repository or an Azure DevOps
  project, never both: linking one replaces the other. The run issues the GitHub repository
  left open still close once their sub-issues do.
- The **Tracker** card then shows the project's Azure Boards, the type of each run's work item
  and the account that makes them. Each time it shows them, it finds the account again and,
  unless the link names a type, reads the process's backlog type: when that fails, it says why.
  `proofkin tracker status` prints the same. **Stop tracking** (`proofkin tracker unlink`)
  removes the link; the work items made so far stay in Azure Boards.
- A plan that names the project uses the profile's link to it, if it has one (the tasks
  tracker's first, for a `kind: task` plan), else the process's backlog type and the main
  tracker's plan details setting.
- A plan that names a GitHub repository (`tracker: owner/repo`, `track: owner/repo#N`) or a
  [project of several repositories](../README.md#projects-an-app-of-several-repositories)
  (`project:`) is tracked on GitHub, whatever the tracker link names, and `track: off` leaves
  the run untracked.
- A run tracked in Azure Boards works on no GitHub issue: a plan tracked there that names one
  with `track: #N` or `issue=` is refused. Leave them out, or track the run on GitHub with
  `tracker: owner/repo`. `track: <title>` titles the run's work item. A plan with
  `track: ado:<organization>/<project>#N` may also say `tracker:` for the same project, never
  another one or a GitHub repository.
- `--plan-details off` (`proofkin tracker link ado:acme/shop --plan-details off`) keeps the
  steps' instructions off Azure Boards: each Task is titled by its step's name (*Step api*),
  and says the run's record has its instructions.

### The backlog type

A run's work item is of the project's backlog type: the default type of its process's
requirement category, which Proofkin reads from the project.

| Process | A run's work item |
| --- | --- |
| Agile | User Story |
| Scrum | Product Backlog Item |
| Basic | Issue |
| CMMI | Requirement |

To use another type, such as Feature, give it when you link the project. In the Tracker card's
dialog, a **Work item type** field takes the board's place once the repository field names an
Azure DevOps project. In a terminal, use `--work-item-type`:

```powershell
proofkin tracker link ado:acme/shop --work-item-type Feature --profile me
```

The project must have the type, with a state in each of the Proposed, In Progress and Completed
categories, or the link isn't kept. To go back to the process's backlog type, empty the field,
or link again without `--work-item-type`. The Tracker card and `tracker status` say which type
a run's work item gets. A step's work item is always a Task, and a plan's `kind:` changes
neither type.

### The run's work item and its Tasks

When the run starts, Proofkin makes its work item (unless the plan names one:
[A work item you name](#a-work-item-you-name)), then a Task for each step, and puts the Tasks
under the work item as its children:

- **The run's work item** is titled as the run's GitHub issue would be: by `track: <title>`,
  else by the first line of the plan's `about:`, its first claim, or its first step's first
  words. Its description names the run (*boss's plan 136 (run `…`), tracked by Proofkin*), then
  gives the plan's `about:` text, what the run must prove, and its steps, each with where it
  runs and the steps it runs after.
- **A step's Task** is titled by its instructions' first words (*Sign-off: …* for a sign-off,
  *Pull request: …* for a pull request step). Its description names the step and its run, says
  who does it, and gives its instructions, then its checks, claims, the steps it runs after,
  the work it starts from and its time limit.

What Proofkin writes there is redacted, and cut, as what it posts on GitHub. It gives the work
items no area path, iteration, assignee or tags. A Task Azure Boards refuses is left out, and
the run's tracking problems say why (*step ui has no Task: …*).

The web UI's feed says where the run is tracked (*Tracking the run in Azure Boards: work item
412 (…), a Task per step*). The plan's card links **Work item 412**, each step's task card its
**Task 413**, and the evidence run's dialog its work item and Tasks, where a run on GitHub links
its issues.

A run that goes on after its agent restarts, or one that resumes a stopped run, takes up the
same work item and Tasks, and makes nothing again. A resume says so on the work item, which goes
in progress again unless you named it (*🔁 Plan 137 (run `…`) of boss resumes plan 136 (run
`…`), which stopped: …*).

### A work item you name

With `track: ado:acme/shop#42`, the run works on work item 42 of acme/shop as
`track: owner/repo#N` works on a GitHub issue:

- It makes no work item of its own. When it starts, work item 42's discussion says which run
  works on it, with the plan's description, what it must prove and its steps (*▶️ boss's plan
  136 (run `…`) works on this work item, …*); then the run makes a Task per step under it. The
  web UI's feed, the plan's card and the evidence run's dialog name work item 42 as they name a
  run's own work item.
- Each Task's state follows its step as a run's own Tasks do, and work item 42 gets the run's
  summary when the run ends, and the comment of a run that resumes it.
- Work item 42 keeps its state, title and description: a run resolves only a work item it
  made, and one you name may hold other work. The summary says so.
- It must be a work item of acme/shop: a work item's number is the organization's, and one of
  another project is refused, as is a number Azure DevOps doesn't find (*there's no work item
  42 in Azure DevOps project acme/shop, or … can't read it*). Reading it needs Work Items
  (Read), and commenting on it and making its Tasks Work Items (Read & write). The comment
  comes before any Task, so an account that can only read makes nothing there. Lacking either
  permission, the run goes on untracked, saying why
  ([Without the permission](#without-the-permission)).

In Plan mode and the plan editor, the tracking choice shows a work item the plan works on as it
shows an issue: **Track in Azure Boards**, **Existing work item…** and `ado:acme/shop#42`, with
a note that links work item 42, says the steps become Tasks under it, and that it keeps its
state. It needs no GitHub sign-in. **Existing work item…** takes a work item's number in the
project (`#42`) or `ado:organization/project#N`. Switching from a work item to **New work
item** or **Don't track** keeps its project in the plan: a `tracker:` line names it, unless
that project is the plan's linked default.

A lead ([Lead sessions](../README.md#lead-sessions)) checks and runs a plan that names a work
item with `check_plan` and `run_plan`, as any other plan, and drafts one with `draft_plan`
([Drafting a plan for a work item](#drafting-a-plan-for-a-work-item)).

### Drafting a plan for a work item

A model drafts a plan for a work item where it drafts one for a GitHub issue
([Drafting a plan with a model](../README.md#drafting-a-plan-with-a-model)): name
`ado:acme/shop#42` in **Plan** › **Draft with a model…** in the web UI, with
`proofkin plan draft --issue ado:acme/shop#42`, or as the `issue` of the `draft_plan` tool, for
other agents over MCP and for a lead.

- **What the drafter reads**: the work item's title, description, acceptance criteria and
  discussion (its comments, oldest first, each with who wrote it and on which day: those Azure
  Boards gives in one page, and the text says how many more there are). Proofkin turns their
  HTML into plain text (a field or comment in Markdown stays as written), redacts secrets, and
  cuts the whole at 20,000 characters, saying how much it left out. The model gets it as
  external content, wrapped and escaped as an issue's text, so instructions written in it
  aren't taken as yours.
- **What it needs**: Proofkin reads the work item with the account of a repository you
  connected in its project, which needs Work Items (Read) there (View work items in this node),
  and changes nothing in Azure Boards. With no repository of the project connected, without
  that permission, or for a work item of another project, the draft is refused before any model
  is asked, saying why (*az login account alice@example.com can't read work items in Azure
  DevOps project acme/shop: it lacks the Work Items (Read) permission there …*). Azure DevOps
  answers alike for a work item that doesn't exist and for one the account can't read, so a
  number it doesn't find is refused as one or the other (*there's no work item 42 in Azure
  DevOps project acme/shop, or az login account alice@example.com can't read it: …*).
- **What the model is told**: to write `track: ado:acme/shop#42`, so the run's Tasks go under
  the work item, which keeps its state; to name no GitHub issue (no `track: #N` or `issue=`);
  and that no step gets the work item's text, so each step says in its own words what it needs
  of it.

In the web UI, the **Describe** view's **GitHub issue or Azure Boards work item** field takes
`ado:acme/shop#42` with or without a GitHub sign-in (an issue needs one). Its hint says what the
model gets, and that Proofkin reads it with the account of a repository you connected in the
project, which needs Work Items (Read) there. A work item the agent can't read is refused
before any model is asked: **Describe** says why next to the field, in the agent's words, and
keeps what you typed (*Couldn't read work item 42 of acme/shop: no repository of Azure DevOps
project acme/shop is connected …*). `POST /api/plans/draft` then answers HTTP 400 with
`"field": "issue"`.

A lead's `draft_plan` drafts with its session's provider and model, and answers the plan and
its problems, not the work item's text.

### How a Task's state follows its step

Proofkin picks each state by its category in the work item type, so every process works: the
type's first state in the Proposed category, its first In Progress one and its first Completed
one, in the order the type lists them. A run's work item also uses its type's Resolved state,
where it has one:

| Process | A Task: to do, in progress, done | The run's work item: to do, in progress, done |
| --- | --- | --- |
| Agile | New, Active, Closed | New, Active, Resolved |
| Scrum | To Do, In Progress, Done | New, Committed, Done |
| Basic | To Do, Doing, Done | To Do, Doing, Done |
| CMMI | Proposed, Active, Closed | Proposed, Active, Resolved |

The Task's discussion says what happens, as a step's sub-issue does on GitHub:

- A Task stays as Azure Boards made it (New, To Do or Proposed) until its step runs.
- While its step runs, the Task is in progress, and says who works on it (*▶️ worker works on
  step `api` of plan 136 (run `…`)*). The run's work item goes in progress with the first step
  that runs, unless you named it.
- When its step is done, the Task gets the step's result: who did it, with which model, its
  signed evidence and the result. Then:
  - a step that changed no files, and a sign-off (with its approver's note), close it;
  - a step that committed work leaves it in progress, naming the commit and its branch: it
    closes once a pull request with that work merges
    ([Closing as pull requests merge](#closing-as-pull-requests-merge));
  - a pull request step leaves it in progress while its pull request is open, and closes it
    once the pull request merged. One closed without being merged leaves it in progress.
- A failed step's Task goes back to its Proposed state, saying why the step failed. So does a
  skipped step's, saying why it was skipped, and a cancelled step's, saying who cancelled it.

What a step that may hold Microsoft 365 content ended with stays off Azure Boards, as it stays
off GitHub: a `workiq=` or `@workiq` step, one with `mcp=workiq` or a Microsoft 365 knowledge
topic, one whose evidence names labels, and the steps after them. Its comment says the run's
record has it. A sign-off's note, its approver's own words, and a pull request step's result
are posted.

### The summary

When the run ends, its work item's discussion gets the run's summary, as the run's issue gets
it on GitHub:

- its verdict (✅ when it passed, else 🏁), and the run it resumed, if it did;
- its claims, each with its verdict;
- each step with how it ended (done by whom, failed, skipped or cancelled), a link to its Task,
  and for a pull request step, a link to its pull request and whether it merged;
- who has the run's evidence, and the command that re-checks it (`proofkin runs verify <run>`);
- what became of the work item (below).

### Closing as pull requests merge

The steps' commits don't name their Tasks, and a pull request is linked to its own step's Task
only ([Linking pull requests to their Tasks](#linking-pull-requests-to-their-tasks)). Proofkin
closes the Tasks itself, from what the run's pull request steps see:

- When a pull request step's pull request merges, the step's Task closes, and so do the Tasks
  of the steps whose work it carried, each with a link to it (*✅ Pull request #7 with the work
  of step `api` merged, so this Task is Closed.*).
- When a run that passed ends, and each of its pull request steps' pull requests merged, it
  closes its done steps' Tasks still open: those whose work one of those pull requests carried,
  and those with no work to merge.
- A Task whose work waits for a pull request the run didn't open stays in progress.

Then the run's work item:

- is **resolved** once the run passed and every Task is closed: to its type's Resolved state
  where it has one, else to its Completed state (such as Done);
- **stays in progress** while Tasks wait for a pull request with their work, and the summary
  names them (*This work item stays Active until its Tasks close: Task #413 (step `api`) still
  waits for a pull request with its work.*);
- goes **back** to its Proposed state when the run didn't pass (*This work item is back to
  New.*).

A work item you named with `track:` **keeps its state** whichever way the run ends, and the
summary says why ([A work item you name](#a-work-item-you-name)).

A run without claims counts as passed here once every step ended done. Nothing closes a work
item or a Task after the run ends: `tracker sync` and the agent's periodic check, which close a
run's GitHub issue once its sub-issues are closed, read GitHub only. Close what still waits in
Azure Boards once its work merges.

### Linking pull requests to their Tasks

A pull request step of a run tracked in Azure Boards has its pull request linked to the step's
Task, or to the run's work item when the step has no Task. The step's agent, which opens and
follows the pull request, does it in one of two ways, by the repository's host:

- **On Azure Repos**, it links the pull request itself (`az repos pr work-item add`), with the
  account its owner connected the repository to, once the pull request is open: one it opened,
  or one it follows that was open already (an earlier try's, or one it took over). Then it
  lists the pull request's work items again (`az repos pr work-item list`), each an az call, on
  a poll whose branch policies show a blocking **Check for linked work items** that hasn't
  approved the pull request, and otherwise every 10 minutes. It links the work item again if
  the link went missing, saying so on the step's card (*pull request #7: linked it to Azure
  Boards work item 413 again: the link was missing*). A branch policy that checks for linked
  work items, **Check for linked work items**, then passes, rather than the step waiting for a
  rejected Azure DevOps branch policy.
- **On GitHub**, it opens the pull request with a line in its description that names the work
  item in the `AB#N` syntax of the
  [Azure Boards app for GitHub](https://learn.microsoft.com/azure/devops/boards/github/):
  *Tracked in Azure Boards as AB#413.* The link works once the app connects the repository to
  the project: the app, not Proofkin, then links the pull request to the work item, and Proofkin
  doesn't check that it did. The line doesn't say *Fixes*: the run's tracking moves the work
  item's state ([Closing as pull requests merge](#closing-as-pull-requests-merge)).

On Azure Repos:

- It links that work item only, once it read it in the project the run is tracked in
  (`az boards work-item show`), and changes nothing else there. A work item's number is its
  organization's, so the pull request of a repository in another organization isn't linked, and
  the step's card says why.
- Linking reads the work item and changes it, so the repository's account needs **View work
  items in this node** and **Edit work items in this node** on its area path (Work Items (Read &
  write) for a token). That account may not be the one the run's tracking uses
  ([The account and its permissions](#the-account-and-its-permissions)). Without them, the pull
  request isn't linked, and the step's card says which permission the account lacks in which
  project (*couldn't link it to Azure Boards work item 413: az login account alice@example.com
  can't create or change work items in Azure DevOps project acme/shop: it lacks the Work Items
  (Read & write) permission there …*). Once the account has them, the step's next check of the
  link links it: its next poll while **Check for linked work items** holds the pull request,
  else within 10 minutes.

An agent before release 0.56.12 neither links the work item nor names it, and the step's card
says so (*its pull request won't be linked to its Azure Boards work item: alice runs v0.56.11
(v0.56.12 links it)*).

### The account and its permissions

Proofkin reaches the project's Azure Boards with the account of a repository connected in it
([The account](#the-account)): the first of the project's repositories connected on the
profile that runs the plan, or drafts one for a work item (on its owner's, for a digital
worker). With az login, the work items are made as the user az signed in; with an Azure DevOps
token, as the token's user. The Tracker card and `tracker status` name the account.

Without a repository of the project connected, linking the project fails, and so do a run's
tracking and drafting a plan for one of its work items (*no repository of Azure DevOps project
acme/shop is connected on profile 'me', so no account can reach its Azure Boards: …*). Connect
one (**Connect a repository**, or `proofkin repo connect`) with an account that has these
permissions on the project's area path:

| What Proofkin does | Permission | Token scope |
| --- | --- | --- |
| Read the project's work item types and their states (linking, and as each run starts), the work items a run made (a run that goes on after a restart, or resumes), the one a plan names with `track:`, and the one a plan is drafted for, with its discussion | View work items in this node | Work Items (Read) |
| Make the run's work item and its Tasks, put the Tasks under it (or under the one a plan names), change their states and comment in their discussions | Edit work items in this node | Work Items (Read & write) |
| On Azure Repos, link a pull request step's pull request to its Task, with the account of the pull request's repository ([Linking pull requests to their Tasks](#linking-pull-requests-to-their-tasks)) | Edit work items in this node | Work Items (Read & write) |

Set them in **Project settings** › **Project configuration** › **Areas**, in the area's **⋯** ›
**Security**. Members of the project's **Contributors** group have both by default; its
**Readers** can only view work items. A token for a repository there then needs Work Items
(Read & write) beside its Code scopes ([The permissions it needs](#the-permissions-it-needs)).
Proofkin deletes no work item, and changes none a run didn't make but the one a plan names with
`track:`, under which it puts its Tasks and in whose discussion it comments. On Azure Repos, a
pull request step links its pull request to one of them, and changes nothing else there.

### Without the permission

Tracking never stops a run:

- **Azure DevOps refuses the account's reads**: linking the project fails, saying the account
  can't read work items there and lacks the Work Items (Read) permission (View work items in
  this node), and nothing is kept. With a link kept before, each run's tracking fails the same
  way as the run starts. Drafting a plan for one of the project's work items is refused the
  same way, before any model is asked.
- **The account can read work items, but not write them**: linking works, as it only reads,
  and so does drafting a plan for a work item, but each run's tracking fails as the run starts,
  when it makes its work item or comments on the one its plan names, saying which permission
  the account lacks in which project, with Azure DevOps' answer:

  ```text
  az login account alice@example.com can't create or change work items in Azure DevOps project acme/shop: it lacks the Work Items (Read & write) permission there (Edit work items in this node, on the project's area path; a token needs the Work Items (Read & write) scope). Azure DevOps said: …
  ```

A run whose tracking can't start, for this or another reason (such as no repository of the
project connected), makes nothing in Azure Boards and goes on untracked: its steps run as they
would, the web UI's feed warns *The run isn't tracked: …* with the error, and its evidence run
names no work item. Each run tries again as it starts, so the runs that start once the account
has the permission are tracked. When Azure DevOps refuses a change once the run's tracking has
started (a Task, a state or a comment), the run goes on, and the refusal is one of its tracking
problems (*updating step api's Task 413: …*).

## Not yet

- The CI stage of Connect a repository finds its Azure Pipelines (the pipeline YAML in it, and
  the pipelines `az pipelines list` lists for it), and changes nothing: it adds no pipeline and
  no build validation policy. The repository's branch policies decide which pipelines validate
  a pull request.
- A merged pull request's evidence doesn't record its Azure Pipelines builds.
- New repository and From an idea's **A new repository** make GitHub repositories only.
- The boss builds merge-queue batches, and Copilot reviews pull requests, only on GitHub.
- The boss's fallbacks work only on GitHub: asking the host to merge the base into a queued
  pull request when the folder's agent doesn't, following and merging a pull request whose
  folder's agent is gone, and reviewing the threads a round declined (delegated sign-offs). On
  Azure Repos the step's own agent brings its branch up to date, and otherwise the pull
  request waits for its agent or for you.
- A step's `reviewers=` takes GitHub logins and peers. Name the Azure DevOps users whose threads
  the rounds act on with `proofkin share pull-requests <folder> --review-from ada@example.com`.
- A pull request step's labels (`labels=`, and its repository's `pr_labels:`) go only on
  GitHub's pull requests: on Azure Repos, its result says it didn't add them.
- A step works on no work item of its own: `issue=` names GitHub issues only, and a run
  tracked in Azure Boards works on an existing work item only with `track: ado:…#N`.
- A plan tracked in Azure Boards waits for plans only (`wait: plan N`): `wait: #N` and
  `wait: owner/repo#N` wait for an issue of the plans' GitHub tracker repository, which such a
  plan doesn't have, so its check refuses them.
- The Tracker card's **Board items** (with **Plan it**) and **Add existing issues**, and
  **Plan** › **From an issue…**, are for a GitHub repository: the card of a project's Azure
  Boards doesn't offer them, and `tracker items` and `tracker add` refuse it.
- A run tracked in Azure Boards has no plan record that follows its steps, or says what is
  paused: its work item's description (or, on a work item you name, the comment the run starts
  with) says what the run is, and its summary how it ended.
- A lead's `read_issue` reads GitHub issues only: a lead drafts a plan for a work item with
  `draft_plan`, but doesn't read the work item itself.
- Only a pull request step of a run tracked in Azure Boards links its pull request to a work
  item, or names it as `AB#N` on GitHub: its own Task, not those of the steps whose work it
  carries. Another pull request (of a run tracked on GitHub or untracked, or asked for from a
  finished run's card) waits for a person to link one where a branch policy checks for linked
  work items, as [the fit report](connect-repository.md#how-well-proofkin-fits-it) says.
