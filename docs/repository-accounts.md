# Repository accounts

Connecting a repository (issue #1396) starts with the account it uses. GitHub comes first;
Azure DevOps (`az login`, or an Azure DevOps token) follows in part 2.

A connected repository uses one of:

- **gh auth**: an account the GitHub CLI signed in on the repository's host
  (`gh auth login --hostname <host>`). gh keeps its token; Proofkin asks gh for it
  (`gh auth token --user <login>`) each time it uses it, and keeps nothing itself.
- **A GitHub token**: a personal access token you give. It is kept in the OS credential
  store (Windows Credential Manager, macOS Keychain, Linux Secret Service) under the
  profile's service, as entry `<profile>/repo-token/<host>/<owner>/<repo>`. It is never
  written to a file: a profile whose secrets are kept in files (see
  [Accounts and profiles](../README.md#accounts-and-profiles)) can't keep a repository
  token, and uses gh auth instead.

Which repository uses which account is kept in the profile's `repo-accounts.json`, which
holds no secrets. [Connect a repository](connect-repository.md) takes the account first, then
clones the repository with it.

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
