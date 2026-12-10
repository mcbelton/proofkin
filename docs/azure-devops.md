# Azure DevOps

Proofkin works on a repository in Azure DevOps (Azure Repos) as it does on one on GitHub
(issue #1396): [Connect a repository](connect-repository.md) clones it on your digital workers
and takes it through the same stages, pull request steps push their branch and open, follow and
answer their pull request, and the boss merges it. This page says which account it uses, what
that account may need to do, how Proofkin waits for the repository's branch policies, and how
it follows the repository's Azure Pipelines as its pull requests' CI.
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
pushes, pull requests, their threads and the boss's merge. You pick it when you connect the
repository (see [Repository accounts](repository-accounts.md)):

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
doesn't vote, so it never counts as a reviewer of its own pull requests.

### Pull request steps

A step follows its pull request (see
[pull request steps](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)):

- While a required policy still evaluates it, the step's card says it is **waiting for Azure
  DevOps' branch policies to pass**, and asks again on its next poll. It doesn't report the
  pull request ready to merge.
- Once one rejected it, the step's card says it is **waiting for a rejected Azure DevOps
  branch policy to pass**: a person fixes what it rejected (a failed build) or changes their
  vote.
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
- Plan runs are tracked as GitHub issues only (a tracker, `proofkin tracker link`): Proofkin
  makes and links no Azure Boards work items. A branch policy that checks for linked work items
  holds each of its pull requests for a person, as
  [the fit report](connect-repository.md#how-well-proofkin-fits-it) says.
