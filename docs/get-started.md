# Use Proofkin on your repository in 10 minutes

This guide takes you from installing Proofkin to the first plan on your own repository. You
sign in a model provider and GitHub, link your repository with the checks that prove the
work, choose where the work runs, and say what you want to build. The lead then drafts the
plan, and you approve it before anything runs.

The web UI's **Get started** page walks you through the same five steps. Each step says
whether it's done or what's missing, with its action in place, and nothing is signed in,
linked or chosen until you click. You can leave it and come back later. In a terminal,
`proofkin start` does the same.

This guide uses the profile name `me`. Use any name you like.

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

- **The GitHub CLI**, signed in to the account that can push to your repository:
  `winget install GitHub.cli` (or see [cli.github.com](https://cli.github.com)), then
  `gh auth login`. Proofkin uses its sign-in; it never stores a GitHub token.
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
`proofkin auth login codex --profile me`. Get started's first step checks this the way
`proofkin doctor` does.

## 3. Open Get started (1 minute)

Start the agent with the web UI:

```powershell
proofkin --name me --providers copilot --ui
```

Open the link it prints (it ends with `#t=…`). While the agent has no linked repository or
shared folder, **Get started** opens by itself. Later, **Get started** at the top of the page
brings it back until its steps are done.

## 4. Follow the steps (5 minutes)

1. **Sign in a model provider.** Done in section 2. For Copilot, the page can also sign in
   with an account of the GitHub CLI.
2. **Sign in to GitHub.** Pick an account of the GitHub CLI. Proofkin needs the `repo`
   scope to clone, push branches and open pull requests, and `workflow` to change GitHub
   Actions workflows. If the account lacks either, **Grant** (such as **Grant workflow**)
   asks GitHub for what it lacks with a one-time code.
3. **Link a repository.** Type `owner/repo`, or search your repositories and pick one. You
   can also share a folder on this machine instead. Add its checks, one `NAME=COMMAND` a
   line, such as `test=cargo test` or `build=npm run build`. A step's work counts only once
   its checks pass. **Link repository** clones it on this machine, with a worktree per
   task. Starting from nothing? Choose **A new GitHub repository**: **New repository…**
   makes one with your account from a starter (a Node, Python, Go or .NET service, a
   static web app, or empty) with its checks and CI, and links it here. It says what it
   will make, and nothing is created until you confirm.
4. **Choose where work runs.** **Run work on this machine** uses this machine within its
   limits, which the step shows. **Invite a worker…** opens the invite for another machine:
   send it the `proofkin join` command it prints, and the worker sets up your folders and
   runs their checks.
5. **What do you want to build?** Describe it in your words. **Open in Develop** opens
   Develop on your repository with your text in the message box. Send it, and the lead
   drafts the first plan for you to approve.

## Without questions, for scripts

`proofkin start` does steps 2 to 4 in one command and asks nothing:

```powershell
proofkin start --profile me --repo owner/repo --check test="cargo test" --check lint="cargo clippy"
```

- If the profile has no GitHub account yet, it uses the GitHub CLI's active account on the
  repository's host.
- It links the repository with its checks. `--as NAME` gives the folder another name than
  the repository's. A repository already linked is left as it is, so the command can run
  again.
- The work runs on this machine, unless the profile already has a worker.
- It ends by printing each step, done (`OK`) or missing (`MISS`) with what to do.

Run `proofkin start --profile me` in a terminal to answer the steps one question at a time.
Without a terminal, it only prints them. To start from a new repository instead,
`proofkin repo create NAME --starter node --profile me` makes it on GitHub from a starter
and links it with its checks (see
[New repository](../README.md#new-repository-starting-an-app)).

## Next

- [Develop: lead sessions](../README.md#develop-lead-sessions): how the lead drafts,
  revises and runs plans.
- [Add a worker on another machine](../README.md#add-a-worker-on-another-machine), with its
  checks and limits.
- [Troubleshooting](troubleshooting.md), when a step fails, stalls or is slow.
