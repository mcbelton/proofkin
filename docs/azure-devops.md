# Azure DevOps

Proofkin works on a repository in Azure DevOps (Azure Repos) as it does on one on GitHub
(issue #1396): [Connect a repository](connect-repository.md) clones it on your digital workers
and your own peers on other machines (#2191), and takes it through the same stages, pull request
steps push their branch and open, follow and
answer their pull request, and the boss merges it. This page says which account it uses, what
that account may need to do, how Proofkin waits for the repository's branch policies, who its
pull requests ask to review and how they are tagged, how the boss's merge queue and fallbacks
work there, how it follows the repository's Azure Pipelines as its pull requests' CI and
records their builds, and how it tracks runs in the project's [Azure Boards](#azure-boards).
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

The boss merges with the account its owner connected the repository to, and does its
[merge queue's batches and fallbacks](#the-bosss-merge-queue-and-fallbacks) with it too: when
the boss is another person's agent, they connect the repository on their profile too.

### On your own peers' machines

For a squad or the workers you name, the members that are your own peers on other machines,
such as dev boxes or Cloud PCs, clone the repository with the az login account it uses (#2191,
see [Connect a repository](connect-repository.md#on-your-own-peers-machines)). Each one's Azure
CLI must be signed in as the same user: the peer's agent checks it with `az account show`
there, then reaches the repository with it as above, keeps it there as the repository's
account, and shares the clone with you as the folder. No token is sent to a peer, so a
repository connected with an Azure DevOps token is cloned only on your digital workers: connect
it with az login to reach your peers.

Install the Azure CLI and its `azure-devops` extension on each of those machines. A peer whose
az isn't signed in as that user is named with the command to run there, with your az sign-in's
tenant, and the others go on:

```text
devbox2: az isn't signed in as alice@example.com: run `az login --allow-no-subscriptions --tenant <tenant>` there, then Connect again
```

- **az isn't signed in**, or **is signed in as another user**: run
  `az login --allow-no-subscriptions --tenant <tenant>` there, as your user.
- **The Azure CLI doesn't run there**: install it with its `azure-devops` extension, then run
  that `az login`.
- **The extension is missing**: `az extension add --name azure-devops` there.
- **Its machine isn't company-managed**: a repository on Azure Repos is a
  [work repository](work-repositories.md), so a peer whose machine is personal, or not known to
  be managed, is named and left out, saying why. If its machine is company-managed, run
  `proofkin agent device managed` there and start its agent again.

Then Connect again: the peers that have the folder keep it, and only the others clone it.

## The permissions it needs

The account needs the **Basic** access level in the organization (Stakeholder access can't use
Azure Repos) and these permissions on the repository, in **Project settings** › **Repositories**
› the repository › **Security**. Members of the project's **Contributors** group have them all
by default.

| What Proofkin does | Repository permission | Token scope |
| --- | --- | --- |
| Clone and fetch the repository, read a pull request, its threads and its branch policies' evaluations | Read | Code (Read) |
| Push a task branch (`p2p/...`): new, then with the fixes and base merges of later rounds | Create branch, Contribute | Code (Read & write) |
| Open a pull request, update it (mark a draft ready), add its reviewers, optional or required, and its tags ([Reviewers and tags](#reviewers-and-tags)) | Contribute to pull requests | Code (Read & write) |
| Answer its review threads, resolve those it fixed, and comment (such as the signed record of the folder's checks) | Contribute to pull requests | Code (Read & write) |
| Set Proofkin's own `proofkin` status on the pull request's head | Contribute | Code (Status) |
| Merge it (the boss completes the pull request) | Contribute to pull requests, and Contribute on its target branch | Code (Read & write) |
| The boss: merge the base branch into a queued pull request's branch when its agent doesn't (a merge commit Azure DevOps makes, then the branch moved to it) | Contribute | Code (Read & write) |
| The boss: build a merge-queue batch branch (`proofkin/queue/<n>`) of merge commits Azure DevOps makes, and delete it once the batch ends | Create branch, Contribute | Code (Read & write) |
| The boss: review the threads a round declined (read the files the pull request changes, answer and resolve the threads, and set the `proofkin` status) | Read, Contribute to pull requests, Contribute | Code (Read & write), Code (Status) |

A token without Code (Status) works: the step says once that it couldn't set the `proofkin`
status, and goes on.

Proofkin doesn't need **Force push** on the repository, and doesn't need or use **Bypass
policies when pushing** or **Bypass policies when completing pull requests**: it pushes a
branch only where it left it, the boss moves a pull request's branch only from the head it
checked to a merge of it, and it completes a pull request only once its blocking policies
pass. The only branches it deletes are the batch branches the boss made: Azure DevOps gives the
account that creates a branch Force push on that branch, which deleting it needs. It doesn't
delete the source branch when it merges, and doesn't vote on pull requests.

### For Azure Pipelines

Following the pull requests' CI ([Azure Pipelines as CI](#azure-pipelines-as-ci)), recording
their builds, running the merge queue's batches, and Connect a repository's CI stage also use
the repository's pipelines. Set these permissions on the pipelines the repository's build
validations run, in **Pipelines** › the pipeline › **⋮** › **Manage security** (or on all of
them, in **Pipelines** › **⋮** › **Manage security**). Members of the project's
**Contributors** group have them all by default; its **Readers** can't queue a run.

| What Proofkin does | Permission | Token scope |
| --- | --- | --- |
| Read a pull request's build validation runs: which build ran on its head, and its result (its branch policies' evaluations) | Read, on the repository | Code (Read) |
| Find the pipelines that build the repository (Connect a repository's CI stage: `az pipelines list`, `az pipelines show`) | View build pipeline | Build (Read) |
| Read a failed run: its timeline and its failed tasks' logs, for the CI-fix round | View builds | Build (Read) |
| Read the builds of a merged pull request's build validations, for its evidence (`az pipelines build show`) | View builds | Build (Read) |
| Queue a build validation that didn't start on the head again (`az repos pr policy queue`) | Queue builds | Build (Read & execute), and Code (Read & write) |
| The boss: queue the builds of a merge-queue batch branch (`az pipelines build queue`) and follow them (`az pipelines build show`) | Queue builds, View builds | Build (Read & execute) |

The builds themselves run as the pipeline's build service, not as this account. Proofkin
changes no pipeline's settings and no branch policy: it only adds the
[starter pipeline](#a-starter-pipeline-for-a-branch-without-build-validation) and its build
validation, on your OK in Connect a repository.

Without one of them, Proofkin says what Azure DevOps answered, and goes on as far as it can:

- Without **View build pipeline**, the CI stage says why it couldn't list the pipelines, and
  still names the pipeline YAML in the clone.
- Without **View builds**, a CI-fix round can't read the failed run's log: the round fails with
  Azure DevOps' answer, and changes nothing. A merged pull request's evidence records no builds,
  and the step's result says it couldn't verify the merged head's checks.
- Without **Queue builds**, the step says it couldn't queue CI again, and waits for the build
  validation to run, or for you. The boss builds no batch: the repository's pull requests merge
  one at a time, and their cards say the boss couldn't queue the build.

### For the starter pipeline

Adding the [starter pipeline](#a-starter-pipeline-for-a-branch-without-build-validation) needs
these permissions, for the parts of it still to do. Before it offers the pipeline, the CI stage
asks Azure DevOps (its security API) whether the repository's account has them:

| What Proofkin does | Permission |
| --- | --- |
| Commit the pipeline's YAML to the default branch | Contribute, on the repository |
| Create the pipeline that runs it | Edit build pipeline, on the project's pipelines |
| Make that pipeline a blocking build validation of the branch | Edit policies, on the repository |

Members of the project's **Contributors** group have the first two by default; **Edit
policies** is usually the **Project Administrators**'. A token needs scopes that let it make
those calls and read the account's permissions: when Azure DevOps doesn't answer, the stage says
it couldn't read what the account may do, and offers nothing.

### For the Inbox's pull request reviews

The [Inbox](inbox.md)'s [pull request reviews](inbox.md#pull-request-reviews)
([#2189](https://github.com/mcbelton/proofkin/issues/2189)) read a pull request someone asks
you to review with the repository's account: the pull request, then the files and lines it
changes (Read, token scope Code (Read)). In between, they ask Azure DevOps (its security API)
whether the account has **Contribute to pull requests** on the repository, and leave a pull
request it may not review to you, saying why. When Azure DevOps doesn't answer, the handler
says it couldn't read whether you may review it.

Each reader's browser fetches an image in a pull request thread, so the Inbox removes remote
images and HTML comments from the Markdown it posts there from a model's words, in the draft
already, and shows *(image removed: host)* in their place
([#2711](https://github.com/mcbelton/proofkin/issues/2711); see
[Hidden text and images in what it posts](inbox.md#hidden-text-and-images-in-what-it-posts)).
The same goes for the step's or model's words in a pull request step's description on Azure
Repos; Proofkin's own links, signature and check marks stay as they are.

### For Azure Boards

Tracking runs in the project's [Azure Boards](#azure-boards) also needs **View work items in
this node** and **Edit work items in this node** on the project's area path (token scope Work
Items (Read & write)), and drafting a plan for one of its work items needs the first (Work Items
(Read)): see [The account and its permissions](#the-account-and-its-permissions). The Inbox's
assigned-work handler needs the first too, to read the work items assigned to you
([Work items assigned to you, in the Inbox](#work-items-assigned-to-you-in-the-inbox)). On Azure
Repos, a pull request step of such a run links its pull request to its Task with the
repository's account, which needs both of them there too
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
[pull request steps](pull-request-steps.md)):

- While a required policy still evaluates it, or once one rejected it, the step's card names
  what each still needs (#2496), as it names a GitHub base branch's rules
  ([merge rules](merge-rules.md#azure-repos-branch-policies)): *build validation `CI` is still
  running*, *1 of 2 approving reviews still needed*, *required reviewer `Ada` to approve*,
  *1 unresolved conversation* with a link to it, *a work item linked to the pull request*,
  *status check `ci/lint` to succeed*, or *branch policy `X` to pass*. It asks again on its next
  poll, and doesn't report the pull request ready to merge. A person fixes what a policy
  rejected (a failed build), changes their vote, or resolves the conversation. A policy it
  can't name keeps the older words: **waiting for Azure DevOps' branch policies to pass**, or
  **waiting for a rejected Azure DevOps branch policy to pass**.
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
- Once they all pass, it completes the pull request at that head, with the first merge type
  the target branch's **Limit merge types** policy allows of a merge (no fast-forward), a
  squash, a rebase and a semi-linear merge (#2496); with a merge commit without such a policy.
  A squash commit is titled "<pull request title> (#N)" and keeps every commit's trailers once,
  as on GitHub. When the policy allows none of them, the boss leaves the pull request to its
  owner and says why. Azure DevOps refuses when the head moved meanwhile, and the boss never
  bypasses a policy (it never sets `bypassPolicy`). Its merge record, and its comment on the
  pull request, name the Azure DevOps account.

The boss never completes on its own a pull request that changes `.proofkin/` (#2300; see
[changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)). Before it
merges, it reads the files the ready head changes: those Azure DevOps' commit diff lists of the
head since its common commit with the current target branch tip, a renamed file's old path
too, 100 at a time, up to 3,000. The last build may have tested an older target.
When one is in `.proofkin/`, or Azure DevOps doesn't list them
all, it leaves the pull request to you (*the boss left the merge to you: it changes .proofkin/,
a change the boss never merges on its own (…)*). Complete it in Azure DevOps, or approve the
change with **Merge as owner…** on the step's card to have the boss merge it
([#3040](plans.md#what-the-boss-does-by-itself)). The card names the files but shows no diff,
as the boss reads none from Azure DevOps, so each new head, base branch or base commit asks
you again. **Try the merge again** reads the files again, and still leaves a `.proofkin/`
change to you.

## Reviewers and tags

A pull request step asks its reviewers and adds its labels on Azure Repos as on GitHub
([pull request steps](pull-request-steps.md)),
with the repository's account, once, as it opens the pull request (issue #1894).

### Reviewers

- `reviewers=` takes Azure DevOps users by email, beside GitHub logins, peers and squads. Each
  is an optional reviewer; a `!` after the email makes them a required one:

  ```text
  api @alice:shop verify=test Add the CSV export endpoint
  ship after api pr @alice:shop reviewers=ada@example.com,bo@example.com! Ship the CSV export
  ```

- Each is asked once, whatever its case, and is required if one of its names says so. A `!`
  after anything but an email is refused (*reviewers= makes only Azure DevOps users required, by
  email with a '!' after it*).
- The folder's agent adds each user as an optional reviewer (`az repos pr reviewer add`, which
  adds no other kind), then makes a required one required through Azure DevOps' REST API. A user
  Azure DevOps can't find isn't added. One it adds but can't make required, such as a guest
  whose Azure DevOps user name isn't their email, reviews it as an optional reviewer.
- The step's result names them, and why one wasn't asked or made required: *Asked to review:
  ada@example.com, bo@example.com (required), guest@partner.example (optional only, not made
  required: …).*
- Review rounds act on the threads of the users its `reviewers=` names, as on GitHub, beside
  those the folder's owner names with `proofkin share pull-requests <folder> --review-from`.
- Proofkin doesn't vote: a merge waits for the branch policies that require reviewers
  ([Branch policies](#branch-policies)), and the step's card names the approvals they still
  need.
- When the step's folder's repository is on GitHub, the plan check warns that Azure DevOps users
  aren't asked there (*reviewers= names the Azure DevOps user ada@example.com, but shop's
  repository is on GitHub: only GitHub logins are asked to review its pull requests*), and the
  step's result says each wasn't asked.

### Tags

- A step's `labels=`, then its folder's repository's `pr_labels:`
  ([labels for pull requests](plan-conventions.md#labels-for-pull-requests)), become the pull
  request's tags. The agent adds them one at a time (Azure DevOps' pull request labels API, a
  preview, through `az devops invoke`), and Azure DevOps must confirm each.
- The step's result names them (*Labeled: windows, ci.*). One Azure DevOps refuses stops the
  rest, and the step goes on: its result lists the step's labels as not labeled, saying which
  tags went on before the one refused, and Azure DevOps' answer.
- Tags start no pipeline, so the boss waits for no check a label starts there: those are GitHub
  Actions workflows that run when a label is added.
- An agent on an earlier release adds no tags and asks no Azure DevOps user: the step's result
  says so.

## The boss's merge queue and fallbacks

The boss runs [the merge queue](plans.md#the-merge-queue) and its fallbacks on Azure Repos
as on GitHub (issue #1894), with the account its owner connected the repository to: its
batches, merging the base into a queued pull request its agent doesn't bring up to date,
following a pull request whose agent is gone, and reviewing the threads a round declined.

### Merge-queue batches

- When two or more pull requests at the front of a repository's queue are ready, the boss tests
  up to 4 together (`proofkin plans merge-queue strict --batch <n>` changes that) on a batch
  branch, `proofkin/queue/<n>`. Azure DevOps builds it from the
  base branch's tip with each pull request merged in, in queue order: each merge is a commit it
  makes on the one before (its merges API, through `az devops invoke`), named *Merge pull
  request 7 into proofkin/queue/3*. The boss then makes the branch at the last (its refs API).
  A branch of that name left from before goes first.
- Azure DevOps runs build validations only on pull requests, so the boss runs them on the
  batch branch: it queues a build of the pipeline of each required build validation of the base
  branch's policies, once, at the batch branch's head (`az pipelines build queue`), and follows
  those builds (`az pipelines build show`), each confirmed a build of that head. The batch
  fails once one failed or was canceled, and passes once each succeeded, partly too, as a build
  validation passes then.
- Once they pass, the boss completes the pull requests in order, each at the head it tested,
  without bypassing a policy, so the base branch ends with the tree the builds tested; then it
  deletes the batch branch. The step's card says which batch its pull request is in, and the
  plan records the merge as the boss's, naming the Azure DevOps account.
- A pull request that conflicts with the base or with those merged in before it makes no batch
  branch: it takes its turn alone, and the batch names it. One Azure DevOps refuses to complete
  takes its turn alone, with those after it, and a failing batch is split, as on GitHub.
- **CI must run on batch branches.** The boss builds batches once the repository's default
  branch has a required build validation that names a pipeline, as it reads the branch's
  policies; it reads them again every 10 minutes. Optional and disabled build validations, and
  other policies, don't count, and don't run on a batch. Without one, the repository's pull
  requests merge one at a time, each alone at its own head, and the card says why (*one at a
  time: CI doesn't run on batch branches: main has no required build validation policy, whose
  pipeline the boss would run on them*). They do too once Azure Pipelines refuses to queue a
  build on a batch branch, such as without **Queue builds** (*CI doesn't run on batch branches:
  the boss couldn't queue `Build (CI)` on one: …*).

### Bringing a queued pull request up to date

A pull request that takes its turn alone merges only once its build validations ran on a
commit that contains the base branch's tip ([The boss's merge](#the-bosss-merge)). When the
base moved on, the boss asks the step's agent to merge it in. When the agent can't (it runs a
release before v0.53.0, isn't connected, or hasn't pushed within 5 minutes), the boss does it
itself:

- Azure DevOps makes the merge commit of the ready head and the base branch's tip (its merges
  API, a preview, through `az devops invoke`), with the message the agent would give it
  (*Merge main into p2p/boss/…*). The boss moves the branch to it from the ready head only (its
  refs API): once the branch moved, it merges nothing.
- The build validations then run on the merge. The pull request keeps its place while they do,
  for up to an hour, and its card says so (*1st in the merge queue for acme/shop: waiting for CI
  on the merge: the boss merged main in through Azure DevOps (…); it keeps its place. Azure
  DevOps' passing branch policies aren't enough: main moved since its CI ran*). The boss
  completes it at the merge once its policies pass there.
- A merge that conflicts leaves the branch to the step's conflict round, out of the queue. Any
  other refusal leaves the merge to you, with what Azure DevOps said.

### A pull request whose agent is gone

When no peer can take over a pull request step's pull request, the boss follows it with the
repository's account, as it does on GitHub, without pushing to its branch or running rounds,
and merges it when automatic merges are on:

- While a blocking policy still evaluates it, the boss waits, naming it (*waiting for Azure
  DevOps' branch policies to pass: Build (CI)*), and the step's card says how CI stands.
- It leaves the pull request to a person when a build validation failed (*failed build
  validations need to be fixed: Build (CI)*), a policy rejected it (*Azure DevOps' branch
  policies rejected the pull request: Required reviewers*), it has conflicts or a review thread
  is open, or the head no longer contains the signed work, as Azure DevOps' commit diff compares
  them (*the branch no longer contains the signed work*).
- It names a build validation that didn't run on the head, as the step does, but nothing queues
  it again (*CI didn't start on `abc1234`: Azure Pipelines didn't run its build validation
  `Build (CI)` (its last build's result expired); no peer follows the pull request to queue it
  again: queue it in Azure DevOps*). A pull request no build validation applies to has no CI,
  and no peer runs the folder's checks: it waits.
- Once its policies pass on a head that contains the signed work, the boss completes it there,
  without bypassing a policy, naming the Azure DevOps account in its audit and on the pull
  request.
- Its evidence records no Azure Pipelines builds: only the step's own agent records them
  ([The builds in a merged pull request's evidence](#the-builds-in-a-merged-pull-requests-evidence)).
  A run without claims then warns that they are missing, as for a pull request whose CI can't
  be confirmed.

### Declined review threads

With delegated sign-offs on, the boss's model reviews the threads a round declined, as on
GitHub ([pull request steps](pull-request-steps.md)):

- The boss reads the pull request, whether the round's failed `proofkin` status is the latest on
  its head, and the declined threads. Azure DevOps gives no diff of a pull request, so the boss
  makes one: the files its commit diff names (from its common commit with the base), each one's
  text before and after (its items API), compared by git as `git diff` writes a diff, for up to
  100 files, saying how many it left out. Its model's prompt names Azure DevOps.
- A decline the model upholds gets its reply as Proofkin's own, and is resolved (*The boss
  agrees: …*). One to redo gets its reply as a reviewer's comment and stays active, for the
  step's next round (*The boss disagrees: …*).
- Once it upheld them all, the boss sets the `proofkin` status to success (*The boss reviewed
  and resolved the declined comments*), and completes the pull request once its policies pass.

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
  pull request ([Repositories without CI](lifecycle.md#repositories-without-ci)). Connect a
  repository can add a build validation to a default branch that has none
  ([A starter pipeline](#a-starter-pipeline-for-a-branch-without-build-validation)).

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

### The builds in a merged pull request's evidence

When a pull request step sees its pull request merged and the plan relies on its CI (a plan
without claims, checks the boss left to it, or checks that fail on the worker without the
change too, #2853), its signed evidence records the merged head's
Azure Pipelines builds, as a merged GitHub pull request's records its checks (issue #1894):

- Azure DevOps must confirm that the pull request completed from the step's branch, at a full
  head commit.
- Each blocking build validation that applies to it is a required check, named as the step's
  card names it (such as `Build (CI)`), with its verdict on the merged head: `SUCCESS` or
  `FAILURE` once its build of the pull request's last merge finished, `IN_PROGRESS` while that
  build runs, and `EXPECTED` without one. A result that expired once the merge updated the
  target branch still passed; a build of an earlier merge didn't run on the head.
- Proofkin reads each build (`az pipelines build show`): it must have built this pull request,
  from its merged head when Azure Pipelines names the head. It records how long a finished one
  took.
- Optional and not applicable build validations, and other policies, aren't checks.
- They are recorded only when each passed. With one failed, still running or missing, or
  none at all, nothing is recorded, and a run without claims warns that they are missing;
  checks the boss left to the pull request's CI are named in the step's result with how each
  stands.
- When Proofkin can't read them, nothing is recorded, and the step's result says it couldn't
  verify the merged head's checks.
- They are recorded by the step's own agent: a pull request the boss followed and merged
  without it ([A pull request whose agent is gone](#a-pull-request-whose-agent-is-gone))
  records none.

The run's report (`report.md`, `proofkin runs show`) lists them under the pull request step, as
*CI checks for pull request #7 merged at `…`:*, and a run without claims says *No claims; CI
checks are recorded with the pull request step below.*

### A starter pipeline for a branch without build validation

Connect a repository's **Find its CI** stage ([its stages](connect-repository.md#the-stages))
offers a repository whose default branch has no build validation a starter pipeline, **Proofkin
checks**, in `.azure-pipelines/proofkin-checks.yml` (issue #1894):

- It runs the folder's checks, a job each, on a Microsoft-hosted agent: `ubuntu-latest`, or
  `windows-latest` when a check runs something only Windows has. Pushes to the branch run it,
  and the branch's build validation runs it on each pull request, as Azure Repos ignores a YAML
  pipeline's `pr` trigger. A folder without checks is offered none.
- The stage offers it once az could list the repository's pipelines and the branch's policies,
  and only when the repository's account may add it: Azure DevOps says the account has the
  [permissions](#for-the-starter-pipeline) adding it still needs, and, while its YAML isn't on
  the branch yet, the branch has no required policy, as those take changes only through pull
  requests, which Proofkin doesn't bypass. Otherwise it says why and offers nothing
  (*Azure Pipelines: the main
  branch has no build validation, and Proofkin can't add a starter pipeline: az login account
  alice@example.com lacks the permission: Edit policies, on the repository*).
- Your OK, with the repository's account, commits the YAML to the branch at its tip (Git's
  pushes API), creates the pipeline that runs it without running it (`az pipelines create`),
  and makes that pipeline a blocking build validation of the branch
  (`az repos policy build create`), queued automatically on each pull request, with a valid
  duration of 720 minutes. The stage then links to the new pipeline, and offers nothing
  more. **Skip** adds nothing.
- The commit goes straight to the branch, with no pull request to catch a difference, so your
  OK adds the YAML only as the stage showed it. In the web UI, the stage shows the YAML to read,
  and its OK, **Add the pipeline** (*Adding…* while it runs), sends what it showed; at the
  terminal, `proofkin repo connect` prints it before it asks. When the stage finds it changed
  meanwhile (the folder's checks changed, another file landed at its path on the branch, or the
  file it read there is gone), the OK is refused, saying to look at the CI stage again, and
  nothing is added.
- Whether the YAML is on the branch is read from Azure Repos at the branch's tip, not from the
  worker's clone. After an add that failed part way, the stage asks only for what is left, and
  its OK commits no file and makes no pipeline that is there already.

Its builds are then the pull requests' CI ([Build validation runs are the pull request's
checks](#build-validation-runs-are-the-pull-requests-checks)), and the boss's batches run it
on batch branches ([Merge-queue batches](#merge-queue-batches)).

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
  [project of several repositories](plans.md#projects-an-app-of-several-repositories)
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

A lead ([Lead sessions](lead-sessions.md)) checks and runs a plan that names a work
item with `check_plan` and `run_plan`, as any other plan, and drafts one with `draft_plan`
([Drafting a plan for a work item](#drafting-a-plan-for-a-work-item)).

### Drafting a plan for a work item

A model drafts a plan for a work item where it drafts one for a GitHub issue
([Drafting a plan with a model](plans.md#drafting-a-plan-with-a-model)): name
`ado:acme/shop#42` in **Plan** › **Draft with a model…** in the web UI, with
`proofkin plan draft --issue ado:acme/shop#42`, or as the `issue` of the `draft_plan` tool, for
other agents over MCP and for a lead.

- **What the drafter reads**: the work item's title, description, acceptance criteria and
  discussion (its comments, oldest first, each with who wrote it and on which day: those Azure
  Boards gives in one page, and the text says how many more there are). Proofkin turns their
  HTML into plain text (a field or comment in Markdown stays as written), redacts secrets, and
  cuts the whole at 20,000 characters, saying how much it left out. The model gets it as
  external content, wrapped and escaped as an issue's text, so instructions written in it
  aren't taken as yours. Hidden characters (Unicode tag, zero-width and bidi characters) are
  removed from it first, and a note says how many.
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
`"field": "issue"`. Otherwise it answers the plan with its `questions`: what none of your
goal, the work item's text and your decisions settles, which **Describe** shows with a field
for each answer (it takes your `answers` with the next draft, as for an issue, and keeps
every earlier answer of the session as `// decision:` lines in the plan: [Drafting a
plan with a model](plans.md#drafting-a-plan-with-a-model)).

A lead's `draft_plan` drafts with its session's provider and model, in the background (see
[Plans a lead drafts](develop-sessions.md#plans-a-lead-drafts)): its end wakes the lead with
the plan, its problems and the questions the draft leaves open, not the work item's text.

### Work items assigned to you, in the Inbox

The [Inbox](inbox.md)'s built-in **assigned-work** handler ([Work items](inbox.md#work-items),
issue #2193) takes a work item assigned to you in the project of an Azure Repos repository on
for your Inbox that keeps its work items there, under their area paths when it sets some. With
that repository's account, which needs Work Items (Read) there, it reads the work item as the
drafter does ([Drafting a plan for a work item](#drafting-a-plan-for-a-work-item)), and its
state and tags. A work item is yours when Azure Boards says it is assigned to the user az
signed in, or to one of the names you gave the handler for `dev.azure.com`. For a repository
connected with a token, Proofkin asks Azure Boards whether the work item is assigned to the
token's user, with a WIQL query (`@Me`) that goes to `az boards query` in a file. A work item
of another project or area, or assigned to someone else, is left out before any model is asked,
and its comments aren't read. The handler proposes a plan for each work item it takes, or a
question as a comment on it, by its policies ([Policies](inbox.md#policies)). A plan is drafted
from the work item as the handler read it, read again with the repository's account and named
`ado:<organization>/<project>#N`, and runs only on the members you allow for the repository
([Its plans](inbox.md#its-plans)). Once it starts, Proofkin replies on the work item with a
comment of the repository's account, through `az devops invoke`, with your stand-in's AI label.
It then follows the plan through until its pull request merges
([Following it through](inbox.md#following-it-through)): each look reads the work item's state
and, until it finds the plan's pull request, the repository's newest 100 (`az repos pr list
--status=all --top=100`; `az repos pr show` for one from a task's branch whose description the
list cut), and its progress reports and its note go on the work item as comments, the same way.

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
item or a Task as pull requests merge after the run ends: `tracker sync` and the agent's
periodic check, which close a run's GitHub issue once its sub-issues are closed, read GitHub
only. Close what still waits in Azure Boards once its work merges. A run that ended without
finishing leaves its Tasks back to do, so it can be resumed, unless the work item it worked on
is closed ([Closing what a stopped run left](#closing-what-a-stopped-run-left)).

### Closing what a stopped run left

A run that was cancelled or failed leaves its Tasks open, back to do, so it can be resumed
(#4674). That is right while the work is still to do. When the work item the run worked on is
closed, nobody will resume it, and Proofkin closes the Tasks the run made, by the rule a run
tracked on GitHub follows ([A stopped run whose issue is
closed](troubleshooting.md#a-stopped-run-whose-issue-is-closed)). It does so when:

- the run was tracked with `track: ado:<organization>/<project>#N`, so work item N is the one
  its plan names;
- the run ended without finishing (cancelled or failed), and isn't being resumed: no run
  resumes it, none is queued for it, and no automatic resume waits (a run that is being resumed
  is left alone, and its resume takes its Tasks up again);
- work item N is closed: its state is in the Completed category (Closed, Done) or the Removed
  one. Resolved isn't closed, as the work isn't confirmed; a work item that is gone, or the
  account can't read, counts as open.

It holds in either order: N closed first and the run cancelled later (the look when the run
ends finds N closed), or the run cancelled first and N closed later (each periodic tracker
check, **Check now** and `proofkin tracker sync` look again). If N is reopened before the Tasks
change, nothing closes.

What it changes:

- **Only the Tasks the run made**, and only those still open: in no Completed or Removed state.
  A Task a person put under N, a Task of another run, a Task the run closed when its step
  finished (also if a person reopened it) and every Task of a run saved before this release,
  which kept no list of what it made, stay as they are.
- **The state a Task of work that won't be done has**: the Removed state of the Task type where
  its process has one (Agile and Scrum have). Where it has none (Basic, CMMI), the Task goes to
  the state a Task closes to when it is done (*Done*, *Closed*), and the comment says that the
  work wasn't done.
- **Work item N keeps its state**, title and description: it was closed by people, for their
  reasons. It gets one comment, naming the run, the state N is in and the Tasks set to a state:

  ```text
  ⏹️ Plan 136 (run `…`) ended without finishing, and this work item is Closed, so what it left won't be done. The Tasks it made that were still open are set to Removed. Task #413, Task #414.
  ```

  Where its process has no Removed state, it reads *… are set to Done, though their work
  wasn't done: a Task has no state for that here.* The comment comes before the first change
  and is posted once each time the run ends: a later look, a retry or a restart finds it and
  posts no second one, and a Task a person reopens afterwards stays open.
- **Resuming the run afterwards** takes each Task up again as its step runs: the Task goes
  back to in progress, as it does for a Task that was never closed. N gets the resume's comment
  and keeps its state. A Task it can't change, because the account may not edit work items, is
  one of the run's tracking problems. While the resumed run goes on, nothing closes its Tasks
  this way; when it ends unfinished with N still closed, it closes them again, with a comment
  of its own.

The web UI's feed says what happened (*run … ended without finishing and what it worked on is
closed, so Task #413, Task #414 closed as work that won't be done*). If Azure DevOps refuses a
change (the account lacks Work Items (Read & write), say), the feed says why once, and the
next checks try again for up to 7 days, without a second comment. After that, the run's problems
name the Tasks it left open: close them by hand. A Task whose state changed since the first try,
as when a person reopened it, is left as it is. A Task that is gone or the account can't read
is left as it is, and the run's problems say so; if N itself is gone or unreadable, its Tasks
stay.

How this differs from a run tracked on GitHub:

- **The state.** GitHub closes issues *as not planned*. Azure Boards has that state only in
  processes with a Removed state; without one, the Task goes to its Completed state and the
  comment says the work wasn't done.
- **What counts as closed.** GitHub: the issue is closed, however. Azure Boards: the state's
  category is Completed or Removed, so a work item that is Resolved isn't closed.
- **Only one work item.** A step names no work item of its own (`issue=` is GitHub's), so
  only the `track:` work item decides; GitHub waits until every issue the run worked on is
  closed.
- **A run's own work item.** A run that made its own work item (a plan with no
  `track: ado:…#N`) closes neither it nor its Tasks this way: they stay back to do. On GitHub
  the run's own issue closes too, with its step issues.
- **A work item the run didn't make is never closed**, as on GitHub: N, which a plan names, only
  gets the comment.
- **No board status.** GitHub moves a closed issue to *Done* on its Project board; there is no
  separate board status for a work item to update.
- **The comment has no hidden marker.** GitHub looks for one, by the account or a person who
  can push. Azure Boards cleans a comment's HTML, so Proofkin looks for the comment's first
  words in N's comments, and doesn't check who wrote it. If it can't read them all, it changes
  nothing and tries again.
- **The reads.** One query per project reads the states of up to 200 work items of all ended
  runs, and one read per work item type says what their states mean, so a look asks Azure
  DevOps no more for more runs. GitHub asks for all issues in one request per account.
- **The account.** It is the one of the project's first connected repository, as for tracking
  ([The account and its permissions](#the-account-and-its-permissions)).
- **Deleted and unreadable look alike.** Azure DevOps doesn't say which: N missing means its
  Tasks stay, and a Task missing is a note in the run's problems.
- **Resume.** On both, each Task comes back as its step runs. GitHub also reopens the issue the
  run was tracked on at once; Azure Boards leaves N's state alone.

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
  work item linked to the pull request.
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
| Read the project's work item types and their states (linking, and as each run starts), the work items a run made (a run that goes on after a restart, or resumes), the one a plan names with `track:` (also when a run ended, to see whether it is closed), and the one a plan is drafted for, with its discussion | View work items in this node | Work Items (Read) |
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

### Limits of tracking in Azure Boards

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

## Not yet

- Copilot reviews only GitHub's pull requests: on Azure Repos, a pull request step asks for no
  Copilot review and reads none.
- [New repository](lifecycle.md#new-repository-starting-an-app) and
  [From an idea](from-an-idea.md#from-an-idea-1)'s **A new repository** make GitHub repositories
  only. Bring an Azure DevOps repository in with [Connect a repository](connect-repository.md).
