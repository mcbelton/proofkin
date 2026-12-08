# Connect a repository

**Connect a repository** (issue #1396) brings an existing repository into Proofkin: it is
cloned on the digital workers that work on it, and Proofkin learns how to build, test and lint
it, drafts its skill, finds its CI and offers a first plan. GitHub comes first (github.com or a
GitHub Enterprise Server). Azure DevOps repositories come in part 2 and are refused until then,
and Azure Pipelines come in part 3.

It takes the repository's URL (`https://github.com/owner/repo`, `git@github.com:owner/repo.git`
or `owner/repo`), the account it uses (see [Repository accounts](repository-accounts.md)) and
the digital workers or squad that work on it. A squad's members that aren't your digital
workers are named and left out: link the repository on their agents.

[Use Proofkin on your repository in 10 minutes](get-started.md) walks through it from
installing Proofkin, with adding a digital worker first. To start from a new repository
instead, [From an idea](../README.md#from-an-idea)'s **A new repository** makes one on any
connected worker that lets you control it, not only on your digital workers.

## The stages

Each stage first says what it found and changes nothing. Only your OK makes its change.

1. **Clone it on each worker.** The account must reach the repository first. Each worker
   clones it with that account and shares it as a folder (`--as` names it, default the
   repository's name), with full access for you and pull request steps, as a
   [new repository on a worker](../README.md#new-repository-starting-an-app) is. A worker that
   has it already keeps its folder.
2. **Find how to build, test and lint it.** Proofkin proposes checks from its build files (see
   `proofkin share checks --detect`). Then a model task that follows the `build-run-discovery`
   skill starts from those checks and from what
   [Learn this repository](../README.md#learn-this-repository) reads of the repository: its
   docs, build and CI files, and its layout. The task runs read-only in an empty folder. It
   says what it found, and proposes checks of its own, each with why. You keep, edit or drop
   each proposed check. Only the checks you keep are saved on each worker's folder. Without a
   model, the checks come from the build files only.
3. **Draft its skill.** Learn this repository drafts the folder's skill. The draft is kept for
   review and never used. Your OK saves it as you edited it, for every model task in the folder.
4. **Find its CI.** Proofkin lists its GitHub Actions workflows and whether each runs on pull
   requests. A repository without one is offered [Add CI](../README.md#repositories-without-ci)'s
   pull request, opened with the repository's account. An `azure-pipelines.yml` is named, and
   part 3 takes it up.
5. **A first plan.** The `discover` playbook on the first worker's folder: it learns the
   repository into the knowledge base, proves its `test` check (or its first check) passes as
   documented, and asks you to confirm. Your OK saves it as your playbook `connect-<folder>`,
   which Plan mode lists. A folder without checks gets no plan.

## In the web UI

**Connect a repository** on Settings › GitHub opens the flow. Give the repository's URL, and
the dialog shows the accounts the agent offers for its host: for GitHub, an account the GitHub
CLI signed in on that host (picked from those it has), or a token, which goes to the OS
credential store. The account the repository uses already comes first, to keep. Pick your
digital workers, or a squad, and **Connect and review…** connects the account. Then the dialog
lists the stages and shows each one's findings with its question. **OK** makes the change (its
button says what: Clone it, Save the checks, and so on). **Skip: change nothing** goes on
without it. The checks stage shows each proposed check to keep, edit or drop, the skill and
first plan stages show their text to edit, and a stage that fails can be tried again. Closing
the dialog stops the flow: a stage you haven't OKed changes nothing.

## From the command line

`proofkin repo connect` asks for each OK at the terminal (`--yes` answers yes to each, and
keeps every proposed check):

```powershell
proofkin repo connect https://github.com/acme/shop --worker builder --gh-user alice --profile alice
proofkin repo connect git@github.com:acme/shop.git --squad devs --token --profile alice
```

`--gh-user` connects the repository to an account the GitHub CLI signed in. `--token` asks for
a token on a hidden prompt (or reads it from stdin) and keeps it in the OS credential store.
Without either, the repository uses the account it was connected to before. `--using` picks
the provider whose model runs the tasks.

## The agent API

The web UI uses these endpoints:

- `POST /api/repo-connect/accounts` with `{url}` answers what the flow offers for the URL's
  host, changing nothing: `choices`, each an account `kind` with its `label`, `hint` and the
  `fields` the owner gives (a `secret` field goes beside the account, as `token`; `options`
  are the values to pick from); `kept`, the account the repository uses already; and the
  `stages` with their titles. Azure DevOps adds its choices here, and the page needs no change.
- `POST /api/repo-connect/account` with `{url, account, token}` connects the repository to its
  account (`{"kind": "gh-auth", "user": "alice"}`, or `{"kind": "github-token"}` with `token`).
- `POST /api/repo-connect/{stage}`, where the stage is `clone`, `checks`, `skill`, `ci` or
  `plan`, with `{url, workers, squad, folder, provider}`, answers what the stage found:
  `found`, with its `lines`, the `ask` to confirm (`null` when there is nothing to change) and
  its `detail`. With `"confirm": true` it makes the change and answers `done`. The checks
  stage saves `checks` (each name to its command). The skill and plan stages save `text` when
  it is given, else what they found. The checks and skill stages' progress comes as
  `repo-connect` events.

Azure DevOps URLs are refused with a message saying they come next.

## Left for later

- Azure DevOps repositories and accounts (part 2), and Azure Pipelines (part 3).
- After the clone, the workers sync, push and open pull requests with the profile's GitHub
  account, as for any linked repository. Only the clone and Add CI's pull request use the
  repository's own account.
