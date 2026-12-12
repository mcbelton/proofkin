# Repository accounts

Connecting a repository (issue #1396) starts with the account it uses. GitHub came first;
part 2 adds Azure DevOps (`az login`, or an Azure DevOps token) for repositories on Azure Repos
(see [Azure Repos](azure-repos.md)).

A repository's host is picked from its remote: `dev.azure.com`, `ssh.dev.azure.com` and
`*.visualstudio.com` URLs are Azure Repos' (kept as `dev.azure.com` and
`<organization>/<project>/<repository>`); any other is GitHub's.

A connected repository on GitHub uses one of:

- **gh auth**: an account the GitHub CLI signed in on the repository's host
  (`gh auth login --hostname <host>`). gh keeps its token; Proofkin asks gh for it
  (`gh auth token --user <login>`) each time it uses it, and keeps nothing itself.
- **A GitHub token**: a personal access token you give. It is kept in the OS credential
  store (Windows Credential Manager, macOS Keychain, Linux Secret Service) under the
  profile's service, as entry `<profile>/repo-token/<host>/<owner>/<repo>`. It is never
  written to a file: a profile whose secrets are kept in files (see
  [Accounts and profiles](../README.md#accounts-and-profiles)) can't keep a repository
  token, and uses gh auth instead.

A connected repository on Azure Repos uses one of:

- **az login**: an account the Azure CLI signed in (`az login`), by its user name. az keeps
  its sign-in; Proofkin checks that az is signed in as that user (`az account show`) and asks
  az for an Azure DevOps token (`az account get-access-token`) each time it uses it, and keeps
  nothing itself.
- **An Azure DevOps token**: a personal access token you give (with Code read and write). It is
  kept in the OS credential store as a GitHub token is, under the same entry name, and reaches
  the Azure CLI in `AZURE_DEVOPS_EXT_PAT`, never on its command line.

A GitHub account doesn't connect a repository on Azure Repos, nor an Azure DevOps account one
on GitHub. The Azure CLI needs its `azure-devops` extension (`az extension add --name
azure-devops`); `PROOFKIN_AZ` names another `az` program.

Which repository uses which account is kept in the profile's `repo-accounts.json`, which
holds no secrets. [Connect a repository](connect-repository.md) takes the account first, then
clones the repository with it.

## After it is connected

The repository is then reached with its account, on its own host (issue #2191): a pull request
step's pushes (git gets the token as an HTTP header for that host only), its pull request and
review and CI-fix rounds, its clone's updates, the author of the commits made in its folder
(see [pull request steps](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)),
and the boss's merges, which stop if the account changes meanwhile. So one profile can work on
repositories of several accounts and hosts, such as one on github.com with its own GitHub
account and one on a GHE.com host with another. A digital worker reaches a repository with the
account its owner connected it to. A GitHub repository connected to none uses the profile's
GitHub account (`proofkin github login`), a digital worker's its owner's.

## The reach check

Before an account is kept for a repository, and again before it is used, Proofkin asks
GitHub for the repository with it (`gh api repos/<owner>/<repo>`, the token in gh's
environment, never on its command line). When the account can't reach the repository,
nothing is kept, and the error says what is wrong:

- gh hasn't signed in that login on the host: sign it in with `gh auth login`;
- GitHub refused the token: it is wrong, expired or revoked;
- GitHub refused access: the token needs more permissions, or the organization's approval
  (SSO);
- the repository can't be seen: it doesn't exist, or the account has no access to it (a
  fine-grained token must include it).

An account that can only read the repository reaches it, and the check says it can only
read.

On Azure Repos, the check asks for the repository with `az repos show` (az's own sign-in, or the
token in its environment). When the account can't reach it, the error says whether Azure DevOps
refused the token or sign-in, the repository can't be seen, or the Azure CLI lacks its
`azure-devops` extension. Azure DevOps doesn't say there whether the account may push: a push
it refuses says so.
