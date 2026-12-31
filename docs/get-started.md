# Use Proofkin on your repository in 10 minutes

This guide takes you from installing Proofkin to the first plan on your own repository, on
GitHub or on Azure DevOps. You sign in a model provider and the repository's host, add a
digital worker to do the work, and connect your repository: Proofkin clones it on the worker,
finds how to build, test and lint it, drafts its skill, finds its CI and offers a first plan,
and asks for your OK before each change. Then you say what you want to build, and approve the
plan before anything runs. [Azure DevOps](azure-devops.md) has what differs for a repository
there: its account, the permissions it needs, and its branch policies.

This guide uses the profile name `me` and a digital worker named `builder`. Use any names
you like.

## 1. Install (2 minutes)

```powershell
# Windows (PowerShell)
irm https://github.com/mcbelton/proofkin/releases/latest/download/install.ps1 | iex
```

```sh
# Linux / macOS
curl -fsSL https://github.com/mcbelton/proofkin/releases/latest/download/install.sh | sh
```

Then install what the work uses:

- **The GitHub CLI**, for a GitHub repository, signed in to the account that can push to it:
  `winget install GitHub.cli` (or see [cli.github.com](https://cli.github.com)), then
  `gh auth login`. Proofkin uses its sign-in, and keeps no GitHub token in its files: a
  token you give a repository goes to the OS credential store (see section 5).
- **The Azure CLI**, for an Azure DevOps repository, with its `azure-devops` extension:
  `winget install Microsoft.AzureCLI`, then `az extension add --name azure-devops`, and
  `az login` with the account that can push to it. Proofkin uses its sign-in too, and keeps
  no Azure DevOps token in its files (see [Azure DevOps](azure-devops.md#the-account)).
- **A model provider.** For Copilot, install the Copilot CLI (`winget install
  GitHub.Copilot` or `npm install -g @github/copilot`) and use a GitHub account with
  Copilot. For Claude or Codex, install Node.js 18 or later, then run `proofkin setup`.

`proofkin doctor` checks all of this and prints the fix for anything missing.

## 2. Sign in a model provider (1 minute)

A model does the work, with your own account:

```powershell
proofkin auth login copilot --profile me --gh-user <your-github-login>
```

For the others, use `proofkin auth login claude --profile me` or
`proofkin auth login codex --profile me`.

## 3. Open the web UI and sign in to GitHub (1 minute)

Start the agent with the web UI:

```powershell
proofkin --name me --providers copilot --ui
```

Open the link it prints (it ends with `#t=…`). While the agent has no linked repository or
shared folder, **Get started** opens by itself. Each of its steps says whether it's done or
what's missing, with its action in place, and nothing is signed in or linked until you
click. Do its first two steps:

1. **Sign in a model provider.** Done in section 2. For Copilot, the page can also sign in
   with an account of the GitHub CLI.
2. **Sign in to GitHub.** Pick an account of the GitHub CLI. The workers push branches and
   open pull requests with it, so it needs the `repo` scope, and `workflow` to change GitHub
   Actions workflows. If the account lacks either, **Grant** (such as **Grant workflow**)
   asks GitHub for what it lacks with a one-time code. In a terminal:
   `proofkin github login --gh-user <your-github-login> --profile me`.

For an Azure DevOps repository, the account you connect it with in section 5 pushes branches,
opens pull requests and merges them, not this one.

For either host, leave Get started's next step, **Link a repository**, and connect it in
section 5 instead. Get started counts only this agent's own folders, so its **Link a
repository** step stays open once your workers have the repository. Leave the page whenever
you like: **Get started** at the top brings it back.

## 4. Add a digital worker (1 minute)

The repository is cloned on your **digital workers**: agents that work on your accounts,
each with its own folders, checks and limits. In the web UI, **Digital workers** › **New
worker** names one and picks what it runs on your sign-ins. In a terminal:

```powershell
proofkin worker create builder --owner me --providers copilot --start-with-owner
```

`--start-with-owner` starts it whenever your agent starts. To work on the repository with
several workers, put them in a squad (`proofkin squad create`) and pick the squad below.

## 5. Connect your repository (5 minutes)

On **Settings** › **GitHub**, choose **Connect a repository** (it takes Azure DevOps
repositories too). Give it:

- **The repository's URL**:
  - on GitHub, `https://github.com/owner/repo`, `git@github.com:owner/repo.git` or
    `owner/repo`. GitHub Enterprise Server works too.
  - on Azure DevOps, `https://dev.azure.com/<organization>/<project>/_git/<repo>`, an
    organization's `https://<organization>.visualstudio.com/<project>/_git/<repo>`, their ssh
    forms, or a page of the repository.

  Other hosts, such as GitLab, are refused.
- **The account it uses.** Once you give the URL, the dialog offers the accounts its host
  takes (see [Repository accounts](repository-accounts.md)):
  - **gh auth**, on GitHub: an account the GitHub CLI signed in on that host. gh keeps its
    token, and Proofkin asks gh for it each time, keeping nothing itself.
  - **az login**, on Azure DevOps: the account the Azure CLI signed in. az keeps its sign-in,
    and Proofkin asks az for a token each time, keeping nothing itself. If az isn't signed
    in, the dialog says to run `az login`.
  - **A token** you give: a GitHub token, or an Azure DevOps personal access token. It goes to
    the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret
    Service) and is never written to the profile's files. A profile that keeps its secrets
    in files can't keep one: use gh auth or az login.

  A repository connected before offers its account first, to keep. Before an account is
  kept, Proofkin checks it reaches the repository. When it can't, nothing is kept, and the
  error says why: gh or az hasn't signed it in, the host refused the token or its
  permissions, or the account can't see the repository. On Azure DevOps, the account needs
  the permissions [Azure DevOps](azure-devops.md#the-permissions-it-needs) lists.
- **The workers or the squad** that work on it. Each worker clones it. A squad's members
  that aren't your digital workers are named and left out: link the repository on their
  agents. A work repository (on Azure Repos, on a GitHub Enterprise host such as GHE.com, or
  reached with an account you marked with `proofkin github work`) is cloned only on workers
  whose machine is company-managed: on one that is personal, or whose agent can't tell (a Linux
  machine, say), the clone is refused until its owner says it is managed with
  `proofkin agent device managed` ([Work repositories](work-repositories.md)).
- **The folder** it is shared as on each worker. Empty means the repository's name.

**Connect and review…** connects the account, then takes you through five stages. Each
stage first says what it found and changes nothing. Its **OK** button says what it changes,
and only that button changes it. **Skip: change nothing** goes on without it.

| Stage | What it finds | What its OK changes |
| --- | --- | --- |
| 1. Clone it on each worker | That the account reaches the repository, and which workers have it already | **Clone it**: each worker clones it with the account and shares it as a folder, with full access for you and pull request steps. A worker that has it keeps its folder. A running worker lets you use the folder at once; the stage says to restart one that doesn't confirm it. |
| 2. Find how to build, test and lint it | The checks its build files propose, then a model task, following the `build-run-discovery` skill, that reads its docs, build and CI files read-only and proposes checks of its own, each with why | **Save the checks**: you keep, edit or drop each check, and only those you keep are saved on each worker's folder. A step's work counts only once its checks pass. |
| 3. Draft its skill | [Learn this repository](lifecycle.md#learn-this-repository)'s draft of the folder's skill | **Save the skill**, as you edited it, for every model task in the folder. |
| 4. Find its CI | On GitHub, its GitHub Actions workflows, and whether each runs on pull requests. On Azure DevOps, its Azure Pipelines: the pipeline YAML in it (`azure-pipelines.yml`, and the YAML in `.azure-pipelines/`), and the pipelines az lists for it, each with the file it runs, a classic pipeline, or one whose file isn't on its default branch | Without a workflow on GitHub, **Open the pull request**: [Add CI](lifecycle.md#repositories-without-ci)'s pull request, opened with the repository's account. On Azure DevOps, its branch policies' build validations are its pull requests' CI ([Azure Pipelines as CI](azure-devops.md#azure-pipelines-as-ci)). Without one on its default branch, **Add the pipeline**: a [starter pipeline](azure-devops.md#a-starter-pipeline-for-a-branch-without-build-validation) that runs its checks, committed to the branch and made its blocking build validation, with the repository's account, when that account may. |
| 5. A first plan | The `discover` playbook on the first worker's folder | **Save the plan**, as your playbook `connect-<folder>`. A folder without checks gets no plan. |

A stage with nothing to change offers **Next** (**Finish** at the end). A stage that fails
offers **Try again**. Closing the dialog stops the flow: a stage you haven't OKed changed
nothing. The dialog ends by saying how many stages made their change.

### From the command line

`proofkin repo connect` takes the same stages and asks for each OK at the terminal:

```powershell
proofkin repo connect https://github.com/owner/repo --worker builder --gh-user <your-github-login> --profile me
proofkin repo connect git@github.com:owner/repo.git --squad devs --token --profile me
proofkin repo connect https://dev.azure.com/org/project/_git/repo --worker builder --az-user <your-az-user> --profile me
```

- `--gh-user` uses an account the GitHub CLI signed in, and `--az-user` the account the Azure
  CLI signed in (`az login`), for an Azure DevOps repository. `--token` asks for a token on
  a hidden prompt (or reads it from stdin): a GitHub token, or an Azure DevOps token for an
  Azure DevOps repository. It is kept in the OS credential store. Without any of them, the
  repository keeps the account it was connected with before.
- `--worker` names a digital worker (repeat it, or separate names with commas), and
  `--squad` a squad.
- `--as` names the folder, and `--using` picks the provider whose model finds the checks and
  drafts the skill.
- `--yes` answers OK to every stage and keeps every proposed check, for scripts.

[Connect a repository](connect-repository.md) has the details, and the agent's API.

## 6. Say what you want to build (1 minute)

Run the first plan from **Plan** mode: its playbook `connect-<folder>` learns the repository
into the knowledge base, proves its `test` check (or its first check) passes as documented,
and asks you to confirm.

Then choose **Lead** in the composer, pick the worker's folder as its **Folder**, and
describe what you want in your words. The lead drafts the plan, and you approve it before
anything runs.

On Azure DevOps, its pull requests wait for the repository's required branch policies
(required reviewers, build validation) to pass before the boss merges them: their build
validations are their CI, and a failed one starts a CI-fix round with its log. One no build
validation applies to, the boss merges only on the folder's checks: turn that on with
`proofkin share pull-requests <folder> --merge-without-ci`. See
[Azure DevOps](azure-devops.md#branch-policies) and
[Azure Pipelines as CI](azure-devops.md#azure-pipelines-as-ci).

## Starting from nothing: a new repository

No repository yet? Proofkin makes one with your GitHub account from a starter (a Node,
Python, Go or .NET service, a static web app, or empty), with its checks and CI. It makes
GitHub repositories only. It says what it will make, and nothing is created until you
confirm.

- **New repository** (on **Settings** › **GitHub**, or **A new GitHub repository** in Get
  started's **Link a repository** step) makes it and links it on this agent, or, with
  **Link it on**, on one of your digital workers. In a terminal:
  `proofkin repo create NAME --starter node --profile me` (add `--worker builder` for a
  worker). See [New repository](lifecycle.md#new-repository-starting-an-app).
- **New from an idea** (the **From an idea** panel above Tasks) takes an idea from its spec
  to its implementation. Pick the peer that does the work, then **A new repository** with
  its starter, visibility and owner. The peer can be any connected worker, not only one of
  your digital workers:
  - **One of your digital workers** gets the folder with full access for you. Restart the
    worker (or start it): the spec starts once it shares the folder.
  - **A connected worker that isn't one of your digital workers**, such as an agent on
    another machine, must let you control it (`proofkin peers control <you> on` on its
    agent) and run a release that links new repositories. Before you confirm, the worker is
    asked whether it could link the repository: it must be signed in to GitHub on the
    repository's host and have no folder of that name. Nothing is made yet, and the dialog
    says under the repository's name when the worker can't. Once you confirm, your account
    makes the repository, and the worker's own agent clones it with its own GitHub account,
    which must be able to read it. The worker shares the folder with you at once, at the
    access its allowlist gives you, and the spec starts. If the worker can't clone it, the
    repository stays on GitHub, and you're told how to link it on the worker's agent.
  - **A squad** (picked in the dialog, or with `proofkin idea new --peer '#devboxes'
    --new-repo NAME`) gets it on each member that can have it, so the squad's steps run
    there.

  As soon as you pick something that can't work, such as a worker that can't have the new
  repository or a reviewers squad that no longer exists, the dialog says why next to it,
  and Next and Start stop there.

  **Next** previews the three stages before anything runs: each stage's plans and their
  steps, where each runs and its checks, its model runs and, once recent flows show it,
  about how long it takes. You can edit the first stage's plan there; it is checked like any
  other plan, and **Start** runs it as you left it.

  In a terminal, `proofkin idea new --new-repo NAME --peer builder` does the same on any
  worker or squad. [From an idea](from-an-idea.md) walks through the whole flow, from the
  problem to each stage's pull request and approval, and has every detail further down
  ([From an idea](from-an-idea.md#from-an-idea-1)).

## Other ways to start

These still help where Connect a repository doesn't fit:

- **A folder on this machine**, not on GitHub: Get started's **Link a repository** step
  shares it, with its checks, one `NAME=COMMAND` a line, such as `test=cargo test`.
- **A repository on this agent only, with checks you type**: the same step's **Link
  repository** (type `owner/repo`, or search your repositories and pick one) clones it on
  this machine, with a worktree per task. Then **Choose where work runs**: **Run work on this
  machine**, or **Invite a worker…** for another machine, which you send the
  `proofkin join` command it prints. **What do you want to build?** then opens Lead on
  the repository with your text.
- **For scripts**, `proofkin start` does that in one command and asks nothing:

  ```powershell
  proofkin start --profile me --repo owner/repo --check test="cargo test" --check lint="cargo clippy"
  ```

  It uses the GitHub CLI's active account on the repository's host if the profile has none,
  links the repository with its checks (`--as NAME` names the folder; one linked already is
  left as it is), and runs the work on this machine unless the profile already has a worker.
  It ends by printing each step, done (`OK`) or missing (`MISS`) with what to do. Without
  `--repo`, `proofkin start --profile me` asks the steps one question at a time in a
  terminal, and only prints them without one.

## Next

- [Connect a repository](connect-repository.md): each stage, and the agent's API.
- [Azure DevOps](azure-devops.md): the account of a repository on Azure DevOps, its
  permissions, and the branch policies Proofkin waits for.
- [Lead sessions](lead-sessions.md): how the lead drafts,
  revises and runs plans.
- [Add a worker on another machine](internet-p2p.md#add-a-worker-on-another-machine), with its
  checks and limits.
- [Where a worker's builds run](doctor-work-folders.md): what `proofkin doctor` says about its
  work folders, and `proofkin setup work-drive`, which moves them where builds run fast.
- [Troubleshooting](troubleshooting.md), when a step fails, stalls or is slow.
