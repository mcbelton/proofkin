# Azure DevOps

Proofkin works on a repository in Azure DevOps (Azure Repos) as it does on one on GitHub
(issue #1396): [Connect a repository](connect-repository.md) clones it on your digital workers
and takes it through the same stages, pull request steps push their branch and open, follow and
answer their pull request, and the boss merges it. This page says which account it uses, what
that account may need to do, and how Proofkin waits for the repository's branch policies.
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

Azure Pipelines come in part 3. Until then a repository on Azure Repos counts as one without
CI: once its policies pass, a step reports its pull request ready only when the folder lets the
boss merge on its checks (`proofkin share pull-requests <folder> --merge-without-ci`). Its agent
then runs the folder's checks on the head merged with its base, and attaches their signed
record to the pull request ([Repositories without CI](../README.md#repositories-without-ci)).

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

## Not yet

- Azure Pipelines (part 3): the CI stage of Connect a repository names an
  `azure-pipelines.yml`, and changes nothing.
- New repository and From an idea's **A new repository** make GitHub repositories only.
- The boss builds merge-queue batches, and Copilot reviews pull requests, only on GitHub.
- The boss's fallbacks work only on GitHub: asking the host to merge the base into a queued
  pull request when the folder's agent doesn't, following and merging a pull request whose
  folder's agent is gone, and reviewing the threads a round declined (delegated sign-offs). On
  Azure Repos the step's own agent brings its branch up to date, and otherwise the pull
  request waits for its agent or for you.
- A step's `reviewers=` takes GitHub logins and peers. Name the Azure DevOps users whose threads
  the rounds act on with `proofkin share pull-requests <folder> --review-from ada@example.com`.
