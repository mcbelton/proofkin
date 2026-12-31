# Connect a repository

**Connect a repository** (issue #1396) brings an existing repository into Proofkin: it is
cloned on the digital workers and your own peers that work on it, and Proofkin learns how to
build, test and lint it, drafts its skill, finds its CI and offers a first plan. It takes GitHub
repositories (github.com or a GitHub Enterprise Server) and Azure DevOps repositories on Azure
Repos, whose pull requests' build validations are their CI.

It takes the repository's URL, the account it uses (see
[Repository accounts](repository-accounts.md)) and the digital workers, own peers or squad that
work on it:

- **GitHub**: `https://github.com/owner/repo`, `git@github.com:owner/repo.git` or
  `owner/repo`, with an account the GitHub CLI signed in (gh auth) or a GitHub token.
- **Azure DevOps**: `https://dev.azure.com/<organization>/<project>/_git/<repo>`, an
  organization's `https://<organization>.visualstudio.com/<project>/_git/<repo>`, their ssh
  forms or a page of the repository, with the account the Azure CLI signed in (`az login`) or
  an Azure DevOps personal access token (Code: read and write). The Azure CLI needs its
  `azure-devops` extension. [Azure DevOps](azure-devops.md) lists the permissions the account
  needs, and the branch policies Proofkin waits for.

A token goes to the OS credential store, never to the profile's files. A squad's members, and
the workers you name, that are your own peers on other machines get it too (see
[On your own peers' machines](#on-your-own-peers-machines)); a squad's other members are named
and left out: link the repository on their agents. A work repository (on Azure Repos, on a
GitHub Enterprise host such as GHE.com, or reached with an account you marked with
`proofkin github work`) is cloned only on members whose machines are company-managed: the others
are named and left out too, with why ([Work repositories](work-repositories.md)).

[Use Proofkin on your repository in 10 minutes](get-started.md) walks through it from
installing Proofkin, with adding a digital worker first. To start from a new repository
instead, [From an idea](from-an-idea.md#from-an-idea-1)'s **A new repository** makes one on any
connected worker that lets you control it, not only on your digital workers.

## The stages

Each stage first says what it found and changes nothing. Only your OK makes its change.

1. **Clone it on each worker.** The account must reach the repository first. Each worker
   clones it with that account and shares it as a folder (`--as` names it, default the
   repository's name), with full access for you and pull request steps, as a
   [new repository on a worker](lifecycle.md#new-repository-starting-an-app) is. A worker that
   has it already keeps its folder. Your own peers clone it on their machines with the same
   account signed in there; one that can't is named with why and what to run there, and the
   others go on.
2. **Find how to build, test and lint it.** Proofkin proposes checks from its build files (see
   `proofkin share checks --detect`). Then a model task that follows the `build-run-discovery`
   skill starts from those checks and from what
   [Learn this repository](lifecycle.md#learn-this-repository) reads of the repository: its
   docs, build and CI files, and its layout. The task runs read-only in an empty folder. It
   says what it found, and proposes checks of its own, each with why. You keep, edit or drop
   each proposed check. Only the checks you keep are saved on each worker's folder. Without a
   model, the checks come from the build files only. The stage also says which
   [git hook setup](#git-hooks) the repository has.
3. **Draft its skill.** Learn this repository drafts the folder's skill. The draft is kept for
   review and never used. Your OK saves it as you edited it, for every model task in the folder.
4. **Find its CI.** Proofkin lists its GitHub Actions workflows and whether each runs on pull
   requests. A repository without one is offered [Add CI](lifecycle.md#repositories-without-ci)'s
   pull request, opened with the repository's account. An `azure-pipelines.yml` is named. On
   Azure Repos, GitHub Actions don't run and Add CI has nothing to offer: the stage finds its
   Azure Pipelines. It reads the pipeline YAML in the repository
   (`azure-pipelines.yml` or `.yaml`, and the YAML files in `.azure-pipelines/`), and the
   pipelines that build it (`az pipelines list`, then `az pipelines show` for the YAML file each
   runs, for up to 20 pipelines), with the repository's account. It names each pipeline and the
   file it runs, a pipeline whose file isn't on the default branch, a classic pipeline (without
   YAML), and a YAML file no pipeline runs. When az can't list them, it says why and names the
   YAML files. There a pull request's build validations are its CI; the boss merges one no
   build validation applies to on the checks the folder's agent ran, once its branch policies
   pass (see [Azure Repos](azure-repos.md#azure-pipelines)). When the default branch has no
   build validation and the repository's account may add one, the stage offers a starter
   pipeline that runs the folder's checks, `.azure-pipelines/proofkin-checks.yml`, and shows its
   YAML: **Add the pipeline** commits it to the branch, creates its pipeline and makes that the
   branch's blocking build validation. When the account may not, the stage says why and offers
   nothing ([A starter pipeline](azure-devops.md#a-starter-pipeline-for-a-branch-without-build-validation)).
5. **A first plan.** The `discover` playbook on the first worker's folder: it learns the
   repository into the knowledge base, proves its `test` check (or its first check) passes as
   documented, and asks you to confirm. Your OK saves it as your playbook `connect-<folder>`,
   which Plan mode lists. A folder without checks gets no plan.

## On your own peers' machines

Your build squad may be all your own peers on other machines, such as dev boxes and Cloud PCs,
rather than digital workers (issue #2191). For a squad, or the workers you name, each member
that is one of your own peers (allowlisted as [your own](internet-p2p.md#your-own-peers), sharing
with you at full access) gets the repository too: your agent asks the peer's own agent, which
makes each change on its machine.

- **Clone it.** The peer clones it with your repository's account, signed in on its machine as
  the same user: on Azure DevOps, the Azure CLI, checked with `az account show`; on GitHub, the
  `gh` account signed in on the repository's host. It keeps that account as the repository's
  account there, and shares the clone with you as the folder, with full access and pull request
  steps, as a digital worker does. The folder's pull request steps then push, open and follow
  its pull requests, and author its commits, with that account on the repository's host,
  whatever GitHub account the peer's profile signs in with for its other repositories (see
  [Repository accounts](repository-accounts.md#after-it-is-connected)). No token is sent to a
  peer: a repository connected with a token is cloned only on your digital workers, so connect
  it with gh auth or az login to reach your peers.
- **The checks and the skill.** The checks you keep (beside the ones the folder has) and the
  skill you save are saved on each peer's folder too. A peer names each tool the checks need
  that it lacks or has too old there, which checks will fail without it, and its fix.
- **A peer that can't** is named with why and what to run on that machine, and the others go
  on. When no one could clone it, the clone stage fails, so you can try it again.
- **Connecting again finishes what's left.** A peer that has the folder keeps it, and only the
  others are asked to clone it. A peer that has the repository already, as a folder it doesn't
  share with you, shares that folder instead of cloning it again.

When only your peers work on it, the stages after the clone read your own copy of the
repository instead of a worker's: it is cloned once, with the repository's account, into your
profile (`repo-connect/reading`), and shared with no one. A [work
repository](work-repositories.md)'s is read only when your machine is company-managed: on
another, those stages are refused, saying why. The first plan runs on the first
peer's folder. Plans in a [project](plans.md#projects-an-app-of-several-repositories) that has
the repository read its
[plan conventions](plan-conventions.md#where-the-drafter-finds-them) from this copy too.

### What each peer needs

- Its agent running with `--serve`, on a Proofkin release that clones a repository for you.
- Your allowlist marks it as your own, and its allowlist marks you as its owner's own and gives
  you full access.
- **GitHub**: the GitHub CLI, signed in on the repository's host as the same account
  (`gh auth login --hostname <host>`).
- **Azure DevOps**: the Azure CLI with its `azure-devops` extension, signed in as the same user
  (`az login --allow-no-subscriptions --tenant <tenant>`; see
  [Azure DevOps](azure-devops.md#on-your-own-peers-machines)).
- The account reaches the repository from there.
- No folder of that name yet (pick another with `--as`, or the dialog's **Folder name**).
- The toolchains the checks need, such as Node, Python or the .NET SDK. A peer that lacks one
  still gets the folder and the checks, and names the tool with its fix.

### Why a peer can't, and what to run there

Each line names the peer, why, and what to do, most often what to run there, then *Connect
again*:

```text
devbox2: az isn't signed in as alice@example.com: run `az login --allow-no-subscriptions --tenant <tenant>` there, then Connect again
laptop: gh isn't signed in to github.com as alice: run `gh auth login --hostname github.com` there as alice, then Connect again
devbox3: it is offline: start its agent there, then Connect again
devbox4: a machine not known to be managed, so it isn't cloned there: work repositories stay on managed machines; if it is company-managed, run `proofkin agent device managed` there and start its agent again (upgrading an older release), then Connect again
```

| Why | What to run there |
| --- | --- |
| It is offline | Start its agent. |
| It doesn't clone a repository for you: an older Proofkin release, or its agent runs without `--serve` | Start its agent with `--serve`, upgrading an older release. |
| It didn't answer in time (2 minutes, or 10 for the clone) | Check its agent. |
| Its allowlist doesn't mark you as its owner's own | `proofkin peers own <your name> on --profile <its profile>` |
| It gives you less than full access | `proofkin peers allow <your id> --profile <its profile> --delegate --access full` |
| az isn't signed in as your user, or is signed in as another | `az login --allow-no-subscriptions --tenant <tenant>`, as your user |
| The Azure CLI doesn't run there | Install it with its `azure-devops` extension, then `az login --allow-no-subscriptions --tenant <tenant>`. |
| gh isn't signed in to the host as your account | `gh auth login --hostname <host>`, as your account |
| The GitHub CLI doesn't run there | Install it, then `gh auth login --hostname <host>`, as your account. |
| The account can't reach the repository from there | Fix what the line says, such as `az extension add --name azure-devops`, or the account's access to the repository. |
| It already has a folder by that name | Nothing there: pick another folder name (`--as`, or **Folder name**). |
| The repository uses a token | Nothing there: connect it with gh auth or az login instead. |
| Its machine is personal, and the repository is a [work repository](work-repositories.md) (*a personal machine, so it isn't cloned there: work repositories stay on managed machines*) | Nothing there: a work repository goes only to members on company-managed machines. |
| Its machine isn't known to be managed, and the repository is a work repository (*a machine not known to be managed, so it isn't cloned there*): its agent couldn't tell, as on Linux, or it runs a release from before this rule | If the machine is company-managed, `proofkin agent device managed --profile <its profile>` there, and start its agent again (upgrade an older release), then Connect again. For a digital worker on your machine, run it with your own profile. |

The line gives the real names: your name and id on its allowlist, its profile, your az sign-in's
tenant, and the host. `proofkin repo connect` also names each peer with
`` start the agent with `--ui --profile <your profile>` `` when your agent's web UI isn't
running ([From the command line](#from-the-command-line)).

## In the web UI

### Which dialog takes which host

On **Settings › GitHub and the tracker**, **Link repo** uses the profile's GitHub account
on its own host only. Get started's **Link repository** works the same way. In both,
`owner/repo` means a repository on that host. The case of a URL's host doesn't matter, and
`www.github.com` counts as github.com. **Connect a repository** takes any GitHub
host, with a GitHub CLI account for that host or a token.

If you try to link a repository on another GitHub host, such as `corp.ghe.com/acme/app`
from a github.com profile, both link forms explain why and offer **Connect a repository…**
(#4046). Choose it to open Connect with `https://corp.ghe.com/acme/app` filled in. Cancel
returns to the link form with your entries intact.

The message names a GitHub CLI login on that host, such as `alice-corp`, or tells you how to
sign in: `gh auth login --hostname corp.ghe.com`. Connect keeps an existing repository account
selected. For a new connection, it selects the suggested login if it's still signed in.

Only [work repositories](work-repositories.md#what-makes-a-repository-a-work-repository)
get a reminder about company-managed members and tracking: choose the repository's own
tracker on its host (`own`) or turn tracking `off` ([Its tracker and its account](#its-tracker-and-its-account)).
GitHub Enterprise repositories are always work. On github.com the saved account, or the
suggested login for a new connection, decides. An unmarked login gets no work reminder.
A saved token counts as work if any account on github.com is marked as work.

### Connecting a repository

Open **Connect a repository** and give the repository's URL. Then
the dialog shows the accounts the agent offers for its host: for GitHub, an account the GitHub
CLI signed in on that host (picked from those it has), or a token; for Azure DevOps, the
account the Azure CLI signed in on this computer, or an Azure DevOps token. A token goes to the
OS credential store. The account the repository uses already comes first, to keep. Pick your
digital workers and your own peers (each marked *your own peer*), or a squad, and **Connect and
review…** connects the account. Then the dialog
lists the stages and shows each one's findings with its question. **OK** makes the change (its
button says what: Clone it, Save the checks, and so on). **Skip: change nothing** goes on
without it. The checks stage shows each proposed check to keep, edit or drop, and says which
[git hook setup](#git-hooks) the repository has, and what the setup needs that a worker lacks.
The skill and
first plan stages show their text to edit, and a stage that fails can be tried again. Closing
the dialog stops the flow: a stage you haven't OKed changes nothing. Once the stages are
through, the last one, **How well Proofkin fits it**, shows the
[fit report](#how-well-proofkin-fits-it): a row each for Host, Tracker, CI, Merge rules and
Workers, with its status in words, why, and its fix with a link to the doc or the repository's
setting. It changes nothing. When the report can't be loaded, the dialog says why, and the
repository is connected all the same.

## From the command line

`proofkin repo connect` asks for each OK at the terminal (`--yes` answers yes to each, and
keeps every proposed check):

```powershell
proofkin repo connect https://github.com/acme/shop --worker builder --gh-user alice --profile alice
proofkin repo connect git@github.com:acme/shop.git --squad devs --token --profile alice
proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --az-user alice@example.com --profile alice
```

`--gh-user` connects a GitHub repository to an account the GitHub CLI signed in, and
`--az-user` an Azure DevOps repository to the account the Azure CLI signed in (`az login`).
`--token` asks for a token on a hidden prompt (or reads it from stdin): a GitHub token, or an
Azure DevOps token for an Azure DevOps repository. It is kept in the OS credential store.
Without any of them, the repository uses the account it was connected to before. `--using`
picks the provider whose model runs the tasks. `--squad` and `--worker` take your own peers too
([On your own peers' machines](#on-your-own-peers-machines)): it asks them through your agent's
running web UI, and names each one that can't, as the web UI does.

Once the stages are through, it prints the [fit report](#how-well-proofkin-fits-it). Its
checks stage prints the repository's [git hook setup](#git-hooks) too, as the web UI shows it.
`proofkin repo show` prints it again at any time, for the folder the repository is linked as
on you or your digital workers, or for its URL:

```powershell
proofkin repo show shop --profile alice
proofkin repo show https://dev.azure.com/acme/shop/_git/shop --profile alice
```

It also says whether the repository's merges and sign-offs
[stay with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner).

## Its tracker and its account

Where a connected repository's plan runs are tracked is its own mapping (issue #2197): its own
issues (`own`; on Azure Repos, its project's Azure Boards), a tracker several repositories
share on any host you have an account on, an Azure DevOps project's Azure Boards, or `off`.
Map it with **Change** on **Settings › GitHub and the tracker › Repository trackers**, or:

```powershell
proofkin tracker link own --repo shop --profile alice
proofkin tracker link corp.ghe.com/acme/tracking --repo corp.ghe.com/acme/app --profile alice
proofkin tracker list --profile alice
```

A repository with no mapping of its own is tracked by the profile's tracker link when it is on
that link's host; one on another host, such as a GHE.com host when the link is on github.com,
isn't tracked until you map it. A plan's `tracker:` line may name `owner/repo` on the profile's
GitHub host, or `host/owner/repo` on another. [Tracked work](lifecycle.md#trackers-mapped-to-repositories)
gives the four rules that pick a run's tracker, in order.

A GitHub tracker acts with the account mapped to its repository on its host: for `own`, the
account you connected the repository to here, which then also makes the run's issues and is
assigned them. **Repository accounts**, on the same Settings page, shows your accounts per host
with the repositories mapped to each, and each repository's account with **Change**, which
checks the account reaches the repository again, as Connect does
([Repository accounts](repository-accounts.md#in-settings)). The profile's GitHub account is
the default for linking new repositories on its host.

The [privacy guard](lifecycle.md#the-trackers-privacy-guard) refuses a tracker more people can
read than the repository, such as a public tracker for a private repository, and one on
another host that the repository isn't mapped to: when you map it, at the plan check (an error
with its fixes, such as `track: off`), and again when a run starts or resumes. While none of
the workers that hold the repository's folder is online, it checks the repository Connect
recorded for that folder: your digital workers' clones, or the copy Connect reads when only
your own peers have it.

## Git hooks

Connect a repository and `proofkin doctor` say which hook setup the repository has, so you
know whether its own hooks (lint, format, secret scans) are part of how it is built
([#2523](https://github.com/mcbelton/proofkin/issues/2523)):

| Setup | What Proofkin looks for |
| --- | --- |
| pre-commit | `.pre-commit-config.yaml` |
| husky | hook files in a `.husky/` folder |
| lefthook | a lefthook configuration (`lefthook.yml`, `.lefthook.yml`, or another name lefthook reads), or only a local one (`lefthook-local.yml` and its other names) |
| a hooks folder | a folder committed to the repository that its `core.hooksPath` names |

A repository can have none of them or several. Connect and doctor read them from the clone's
current commit, with the `core.hooksPath` set in the clone's own git config, and say so for
each connected repository, or that it has none. Connect's checks stage also gives them to the
web UI as a list of their own, `hooks`, next to its lines. The web UI shows them as one line,
such as "Git hooks: pre-commit (.pre-commit-config.yaml); husky (.husky/: pre-commit).", or
"Git hooks: none.", or that they couldn't be read and why. A setup whose tool the worker lacks
also keeps its own line, saying how to install it.

What doesn't count:

- Plain scripts in a clone's `.git/hooks` are **no hook setup**. They differ per clone and
  can't come from the base branch, so no one else's clone, nor a worker's, has them.
- Proofkin's own `core.hooksPath` for its worktrees never counts. It points at a folder of
  Proofkin's that holds no repository hook.

Connect and `proofkin doctor` also report what the setup needs that the worker lacks: a hook
tool (`pre-commit` for pre-commit, `lefthook` for lefthook, Node for husky) or a hook
environment that isn't installed. Each line says what is missing and how to install it. Install
it on that worker, or leave `hooks` out of `verify:`.

The hooks run only as the `hooks` check, never as git hooks. `verify=hooks` runs the
repository's pre-commit and commit-msg hooks on a step's changes, without credentials and with
a time limit, using the hook config and scripts on the base branch, never the copies the step
changed. It runs them only in the worker's OS sandbox, which denies them the network and
writes outside the check's scratch folder: Bubblewrap (`bwrap`) on Linux, Seatbelt on macOS.
The worker's pre-commit cache is read-only to them. A worker without a sandbox (Windows, or
Linux without Bubblewrap) finds the hooks and checks their tools but launches none: the check
fails, naming the hooks it found and why it ran none. It finds the setup and checks its
tools the same way as Connect and `proofkin doctor`. A missing tool or hook environment fails
the check without running the hooks, as "missing on this worker", and says what is missing, on
which member and how to install it; it never passes with a warning. Its failures go back to the
model like other checks', and a folder's [plan conventions](plan-conventions.md) can add it with
`verify: fmt, clippy, hooks` ([the `hooks` check](evidence-driven-development.md#the-hooks-check)).

Proofkin's own git operations still run no repository hook: worktrees run git with
`core.hooksPath` set to Proofkin's own folder and commit with `--no-verify`, and the clone
updates and pushes made with the account's token run git with hooks off too. Hook code is the
repository's, and a model's change could rewrite a hook to run with git's credentials.

## How well Proofkin fits it

The fit report (issue #1893) says how well Proofkin works with the repository: a row each for
**Host**, **Tracker**, **CI**, **Merge rules** and **Workers**, in that order. Each row says
its status in words, why in one sentence, and the fix, with a link to the doc or the
repository's setting that explains it. A row that works fully has no fix. It shows in three
places:

- Connect a repository's last stage, **How well Proofkin fits it**, in the web UI and at the
  end of `proofkin repo connect`;
- `proofkin repo show <folder>`, at any time;
- `GET /api/repos/{folder}/fit` (see [The agent API](#the-agent-api)).

```text
shop (github.com/acme/shop):
  Host         Works fully     GitHub (github.com, with gh auth account alice): pull requests, checks, CI-fix and review rounds, merge-queue batches and the boss's merge all work
  Tracker      Works fully     GitHub issues: each plan run is an issue in acme/shop and each step a sub-issue
  CI           Works fully     GitHub Actions (.github/workflows/ci.yml) runs on pull requests: Proofkin follows its checks, reads a failed job's log in its CI-fix round, and the boss merges once they pass
  Merge rules  Needs a person  2 required reviewers: pull requests wait for people
                               fix: Ask people to review Proofkin's pull requests, or change the main branch's rules (https://github.com/acme/shop/settings/rules)
  Workers      Works fully     builder has the tools its checks need
```

### What it reads

The report reads only what Connect a repository and `proofkin doctor` read already, as they
kept it in the profile that read it (`repo-fit.json`):

- Connect's **Find its CI** stage keeps the GitHub Actions workflows, the Azure Pipelines and
  the pipeline YAML it found and, on Azure Repos, the base branch's policies.
- `proofkin doctor --profile <worker>` keeps, on GitHub, the base branch's merge rules from the
  rulesets and classic branch protection it reads for signed commits, and the tools each of the
  worker's folders' checks need there.

It also reads the repository's link, its account, your tracker and each folder's pull request
settings from the profiles. It asks no host and changes nothing. A row whose results Connect
or Doctor hasn't kept yet says so, and its fix is to run them. Run them again to bring the
report up to date.

### The statuses

| Status | When |
| --- | --- |
| **Works fully** | Proofkin does all of it by itself. |
| **Works partly** | It works, but some of it isn't supported yet, or Proofkin can't see all of it: another CI service's logs, a rule it couldn't read, a worker without the tools another has. |
| **Needs a person** | Every pull request waits for a person before it merges: required reviewers, code owners, resolved comments or a linked work item. |
| **Missing** | Something Proofkin needs isn't there (an account, a tracker, CI, a worker with the tools its checks need), or Connect or Doctor hasn't read it yet. |

### The rows and their fixes

**Host**: where the repository is.

- GitHub (github.com or a GitHub Enterprise Server): **Works fully**. Pull requests, checks,
  CI-fix and review rounds, merge-queue batches and the boss's merge all work.
- Azure Repos: **Works partly**. Pull requests, CI-fix and review rounds, merge-queue batches,
  the boss's merge and its fallbacks work; Copilot doesn't review its pull requests. The fix
  links to [what doesn't work on Azure Repos yet](azure-devops.md#not-yet).
- Azure Repos without an Azure DevOps account connected: **Missing**, as its workers can't push
  or open pull requests. Fix: connect its account,
  `proofkin repo connect <url> --worker <worker> --az-user <you> --profile <you>` (or `--token`;
  see [The account](azure-devops.md#the-account)).

**Tracker**: where plan runs are tracked.

- A [tracker](lifecycle.md#tracked-work) linked, on GitHub or Azure Repos: **Works fully**.
  With a GitHub repository, each plan run is an issue in it and each step a sub-issue; with an
  Azure DevOps project, each plan run is a work item in its
  [Azure Boards](azure-devops.md#azure-boards) and each step a Task under it.
- No tracker: **Missing** (*Tracker: No tracker: plan runs aren't tracked as GitHub issues*).
  Fix: `proofkin tracker link <owner/repo> --profile <you>`. On Azure Repos, the fix links the
  project's Azure Boards instead, `proofkin tracker link ado:<organization>/<project> --profile
  <you>` ([Tracking a run there](azure-devops.md#tracking-a-run-there)).

**CI**: what runs on its pull requests.

- A GitHub Actions workflow that runs on `pull_request`, or, on Azure Repos, a blocking Azure
  Pipelines build validation: **Works fully**. Proofkin follows its checks, reads a failed
  job's log in its CI-fix round, and the boss merges once they pass.
- A check another service posts that the base branch requires (another GitHub App's check or a
  commit status, or on Azure Repos a status policy), or Azure Pipelines YAML in a GitHub
  repository: **Works partly**. It gates the merge, but Proofkin can't read its logs, so a
  CI-fix round sees only that it failed. Fix: run those checks in GitHub Actions too (on Azure
  Repos, in an Azure Pipelines build validation), or fix their failures by hand
  ([CI-fix logs](ci-fix-logs.md), [Azure Pipelines as CI](azure-devops.md#azure-pipelines-as-ci)).
- No CI (*CI: No CI: it has no GitHub Actions workflow: the boss doesn't merge a plan's pull
  request by itself*), no workflow that runs on pull requests, or on Azure Repos no build
  validation in the base branch's policies: **Missing**. Fix:
  [Add CI](lifecycle.md#repositories-without-ci) (`proofkin repo add-ci <folder>`), run a
  workflow on `pull_request`, or on Azure Repos add a pipeline to the branch's policies as a
  build validation (the link opens the project's repository settings; Connect's **Find its CI**
  stage offers a [starter pipeline](azure-devops.md#a-starter-pipeline-for-a-branch-without-build-validation));
  or let the boss merge
  on the workers' checks, `proofkin share pull-requests <folder> --merge-without-ci`. With
  that on, the row **Works partly**.
- Connect hasn't looked for its CI yet: **Missing**. Fix: run its **Find its CI** stage
  (`proofkin repo connect <url>`). On Azure Repos, when the stage couldn't read the branch's
  policies, the fix is to run it again with an account that can
  ([The permissions it needs](azure-devops.md#the-permissions-it-needs)).

**Merge rules**: what a merge waits for on the base branch.

- No rule needs a person: **Works fully** (*No rule on main needs a person: the boss merges
  once CI passes*).
- Required reviewers, code owners' review, Azure Repos' required reviewers policies or
  comment resolution: **Needs a person** (*Merge rules: 2 required reviewers: pull requests
  wait for people*). Fix: ask people to review Proofkin's pull requests, or change the
  branch's rules. The link opens the repository's rulesets on GitHub, or the project's
  repository settings on Azure DevOps.
- Azure Repos' **Check for linked work items**: **Needs a person**, unless your plan runs are
  tracked in the Azure Boards of a project of the repository's organization, whose pull request
  steps link their pull requests to their Tasks (*every Proofkin pull request waits for a person
  to link a work item, as Proofkin links them only for plan runs tracked in the Azure Boards of
  the repository's organization, to their steps' Tasks*). Fix: track the plan runs there
  (`proofkin tracker link ado:<organization>/<project>`), link a work item to each pull request,
  or make the branch's work item policy optional
  ([Linking pull requests to their Tasks](azure-devops.md#linking-pull-requests-to-their-tasks)).
- A rule Doctor couldn't read: **Works partly**, as a rule it can't see may hold its pull
  requests. Fix: run `proofkin doctor --profile <worker>` with an account that can read them.
- Not read yet: **Missing**. Fix: on GitHub, `proofkin doctor --profile <worker>`; on Azure
  Repos, Connect's **Find its CI** stage. The fix links to [What it reads](#what-it-reads).

**Workers**: the digital workers that cloned it.

- Each has the tools its folder's checks need: **Works fully** (*builder has the tools its
  checks need*).
- A worker lacks a tool its checks need, or Doctor hasn't checked its tools yet: **Works
  partly** while another worker has them all, else **Missing**. Fix: the tool's fix on that
  worker (such as installing the .NET SDK its repository asks for), then
  `proofkin doctor --profile <worker>` again
  ([A worker that can't build](troubleshooting.md#a-worker-that-cant-build), which Doctor's
  fix links to as well).
- No worker has cloned it: **Missing**. Fix: run Connect's clone stage on your workers.

## The agent API

The web UI uses these endpoints:

- `POST /api/repos` (Link repo and Get started) answers 400 for a repository on another
  GitHub host. Alongside `error`, `connect` gives the `reason`, `host`, `url`, the signed-in
  `account` or a `login_command`, and `work` with a `work_note` only for work repositories.
  It neither links the repository nor changes the profile's account.
- `POST /api/repo-connect/accounts` with `{url}` answers what the flow offers for the URL's
  host, changing nothing: `choices`, each an account `kind` with its `label`, `hint` and the
  `fields` the owner gives (a `secret` field goes beside the account, as `token`; `options`
  are the values to pick from); `kept`, the account the repository uses already; and the
  `stages` with their titles. For an Azure DevOps URL, `service` is `Azure DevOps` and the
  choices are `az-login` (its `user` picked from the Azure CLI's signed-in account) and
  `azure-token`.
- `POST /api/repo-connect/account` with `{url, account, token}` connects the repository to its
  account (`{"kind": "gh-auth", "user": "alice"}`, or `{"kind": "github-token"}` with `token`;
  on Azure DevOps `{"kind": "az-login", "user": "alice@example.com"}`, or
  `{"kind": "azure-token"}` with `token`).
- `POST /api/repo-connect/{stage}`, where the stage is `clone`, `checks`, `skill`, `ci` or
  `plan`, with `{url, workers, squad, folder, provider}`, answers what the stage found:
  `found`, with its `lines`, the `ask` to confirm (`null` when there is nothing to change) and
  its `detail`. With `"confirm": true` it makes the change and answers `done`. The checks
  stage saves `checks` (each name to its command). The skill and plan stages save `text` when
  it is given, else what they found. On Azure Repos, the CI stage's `detail.starter` is the
  starter pipeline it offers (its `path`, `yaml`, `branch`, `committed`, and `may`, with
  `why_not` when the account may not add it); its confirm adds it only with `text`, the YAML
  shown, and `committed`, whether it was on the branch already, as the stage showed them. The
  checks stage's `detail.hooks` is the repository's [git hook setups](#git-hooks): its
  `setups`, each with its `kind` (`pre-commit`, `husky`, `lefthook` or `hooks-path`), its
  `config`, `folder` or `hooks` as the kind has them, its `text`, the `tool` its hooks need
  (`null` for none) and `has_tool`, whether this machine has it; an empty list when it has
  none, and `error` instead when they couldn't be read. The
  checks and skill stages' progress comes as `repo-connect` events. Members that are your own
  peers are asked through the agent, and each one's result is a line of `found` or `done`.
- `POST /api/repo-connect/member` with `{peer, ask}` asks your own peer `peer` (by its name on
  your allowlist) what a stage asks it, and answers its `answer`, or `{"error": ...}` when it
  can't be asked (it isn't your own, it is offline, or it doesn't clone a repository for you).
  `proofkin repo connect` uses it.
- `GET /api/repos/{folder}/fit` answers the [fit report](#how-well-proofkin-fits-it) of the
  repository linked as `folder` on the agent's profile or one of its digital workers, changing
  nothing: its `folder`, `repo` (`host/slug`, such as `github.com/acme/shop`), `url` and
  `rows`, in order. Each row has
  its `area` (`host`, `tracker`, `ci`, `merge_rules` or `workers`), `title`, `status`
  (`works_fully`, `works_partly`, `needs_a_person` or `missing`), `status_label` (the status in
  words), `why`, and `fix` (`{text, link}`, or `null` when it works fully). A folder that isn't
  linked answers 400 with `{"error": ...}`.

## Left for later

- After the clone, the workers sync, push and open pull requests on GitHub with the profile's
  GitHub account, as for any linked repository. Only the clone and Add CI's pull request use
  the repository's own account. On Azure Repos, its own account does all of it (see
  [Azure Repos](azure-repos.md)).
- The fit report's **Tracker** row reads the profile's tracker link only: it doesn't show a
  repository's own tracker mapping ([Its tracker and its account](#its-tracker-and-its-account)).
