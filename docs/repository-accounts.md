# Repository accounts

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

Connecting a repository (issue #1396) starts with the account it uses. GitHub came first;
part 2 adds Azure DevOps (`az login`, or an Azure DevOps token) for repositories on Azure Repos
(see [Azure Repos](azure-repos.md)).

A repository's host is picked from its remote: `dev.azure.com`, `ssh.dev.azure.com` and
`*.visualstudio.com` URLs are Azure Repos' (kept as `dev.azure.com` and
`<organization>/<project>/<repository>`); any other is GitHub's.

A connected repository on GitHub uses one of:

- **gh auth**: an account the GitHub CLI signed in on the repository's host
  (`gh auth login --hostname <host>`). gh keeps its token; Proofkin asks gh for it
  (`gh auth token --user <login>`) as it uses it, and never writes it down.
- **A GitHub token**: a personal access token you give. It is kept in the OS credential
  store (Windows Credential Manager, macOS Keychain, Linux Secret Service) under the
  profile's service, as entry `<profile>/repo-token/<host>/<owner>/<repo>`. It is never
  written to a file: a profile whose secrets are kept in files (see
  [Accounts and profiles](accounts-and-profiles.md)) can't keep a repository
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

## When gh renews a sign-in

From 2.108.0, gh can keep sign-ins that expire
([#4634](https://github.com/mcbelton/proofkin/issues/4634)). `gh auth token` and `gh auth status`
then renew an expired one before they answer, and each renewal replaces what gh keeps. Two
renewals of one account at once, or one stopped halfway, could sign it out. So whenever an agent
asks gh for a token or its accounts:

- it takes turns: one lock for each account (host and login), shared by every agent this user
  runs on the machine and freed when its holder ends. `gh auth status`, which can renew any
  account, waits for all of them;
- it never stops gh while it answers. A caller waits up to 2 minutes, then says so and leaves gh
  to finish. An agent that stops asks gh nothing more, and waits up to 10 seconds for the gh that
  answers. If the agent is killed alone, its gh goes on, and the next agent waits for it;
- it never passes `--no-refresh`, and writes no token down.

A service that is stopped lets gh finish too. On Windows gh isn't in the job that ends with the
agent. On Linux systemd asks only Proofkin to end (`KillMode=mixed`), and once the agent has ended,
its service waits up to 2 minutes for each gh that still answers, a digital worker's too; systemd
gives the stop 3 minutes (`TimeoutStopSec=180`). Run `proofkin service install` again, with the same
options, for a Linux service an older Proofkin installed. Ending the agent's whole process tree, or
turning the machine off, can still stop a renewal halfway.

An agent asks gh for the token of its profile's GitHub account, or of a repository's gh account,
as it calls GitHub, pushes or fetches, and when it retries a push. Calls that wait for gh at the
same time share its answer, and the agent keeps no token for later ones. If GitHub refuses the
token (HTTP 401), the agent asks gh again and tries once more, also when gh gives the same one.
The web UI's lists of gh's accounts share one answer for up to 30 seconds, until you add or switch
an account there, change something they show or ask for them with `?refresh=1`. A run that outlives
its token goes on with the renewed one, and after you sign the account in again the next call uses
the new sign-in, with no restart. If gh can't renew the sign-in, the call or push fails
with `no GitHub CLI token for <user> on <host>` and the command that signs it in; no other
account is used instead. Only a clone's fast-forward to what was fetched goes on without a token,
and not when it changes files that have a Git filter, such as Git LFS, which could fetch them with
another account. `gh webhook forward`, which listens for GitHub's events, keeps the token
it started with, so the agent asks gh every 10 minutes and starts it again once gh gives another,
and at least once a day.

The locks are empty files in `~/.proofkin-gh-locks`, in the user's own home folder whatever
`PROOFKIN_HOME` says, as gh's sign-ins are the user's too, and also when `PROOFKIN_GH` names a
script that runs gh. While gh answers, it holds an empty file beside the lock itself, as its
standard input, so its turn lasts until it ends even if its agent ended first. If that file can't
be held, gh isn't asked. None holds an account name or a token. A `gh auth login` or
`gh auth refresh` you run yourself doesn't take the lock.

A Copilot CLI keeps the token it started with. So an agent whose Copilot sign-in comes from gh asks
gh for the token before each run, and needs no restart when it changes:

- if gh gives another token, after a renewal or a new sign-in, new runs share a new Copilot CLI.
  Runs under way finish on the old one, which then ends;
- if GitHub refuses the credentials during a run all the same, the run goes on once on a new CLI, in
  its session, or from the start in the same folder if the session no longer exists. If they are
  refused again, it fails with the sign-in error. If the session can't be resumed for another
  reason, or can't be read to see whether it has the task already, the run tries again and then
  fails rather than give it the task twice;
- the list of models it asks a CLI for is asked once more of a new one in the same way, so a run
  keeps its effort and context window;
- if gh gives no token, the agent keeps the CLI it has, and says why only if the run fails.

## After it is connected

The repository is then reached with its account, on its own host (issue #2191): a pull request
step's pushes (git gets the token as an HTTP header for that host only), its pull request and
review and CI-fix rounds, its clone's updates, the author of the commits made in its folder
(see [pull request steps](pull-request-steps.md)), the boss's requests that peers review and
approve it (issue #4424, on the pull request's own host, never the profile's account on
another host; only peers whose own profile's GitHub account is on that host are asked, and
with no account there itself the boss asks none), the checks of
[peers' accounts](internet-p2p.md#proven-github-accounts) on that host when it isn't github.com
and the profile's account isn't there,
its documents in [the Documents view](specs-and-design.md#the-documents-view) (issue #4576),
and the boss's merges, which stop if the account changes meanwhile. So one profile can work on
repositories of several accounts and hosts, such as one on github.com with its own GitHub
account and one on a GHE.com host with another. A digital worker reaches a repository with the
account its owner connected it to. A GitHub repository connected to none uses the profile's
GitHub account (`proofkin github login`), a digital worker's its owner's. The profile's GitHub
account is so the default for linking new repositories on its host, not every repository's
account: a repository on another host, or one you connect to another account, uses its own.

## Work accounts

A repository is a [work repository](work-repositories.md) when it is connected with a work
account, and its folder then goes only to members on company-managed machines. Azure Repos, and
every GitHub host but github.com (GitHub Enterprise, such as a GHE.com host), are work accounts
as they are. On github.com you say which of your accounts is your company's:
`proofkin github work LOGIN [--host H] --profile P` marks one (`--off` unmarks it; without a
login the command lists the marked ones, and `proofkin github status` tags them *work account*).
A repository reached with a marked account, the one it was connected to or, connected to none,
the profile's own GitHub account on its host, is a work repository. One connected with a token
names no account, and the token may be a marked account's, so it is a work repository as soon as
an account on its host is marked as work (connect it with gh auth for its account to decide). The marks are
kept in the profile (`profile.json`), not in `repo-accounts.json`, and a digital worker goes by
its owner's.

## Trackers and their accounts

A run's tracker (issue #2197) is chosen per repository: each repository maps to one tracker, its
own issues, a shared tracker, an Azure DevOps project's Azure Boards, or off
(`proofkin tracker link <tracker> --repo <repository>`; `proofkin tracker list` shows them). A
plan's `tracker:` line may name `owner/repo`, on the profile's GitHub host, or
`host/owner/repo` on another, such as `tracker: corp.ghe.com/acme/tracking`. See
[Tracked work](lifecycle.md#trackers-mapped-to-repositories) for the four rules that pick a
run's tracker, in order; a repository on another host than the profile's tracker link, with no
mapping of its own, isn't tracked.

Each GitHub tracker acts with the account mapped to its repository on its host: the account
that repository was connected to here, else, on the profile's GitHub host, the profile's
GitHub account. So a repository on a GHE.com host mapped to its own issues has them made by its
own account there, with that account's gh token for that host, not the profile's account on
github.com. Its run's issue and step issues are assigned to that account, and its comments are
that account's. With two accounts on one host, each repository's tracker uses its own. A shared
tracker acts with the account of its own repository, whichever repository's run it tracks.
`proofkin tracker link <tracker> --repo <repository> --account <login>` connects the tracker's
repository to a gh auth login on its host first, checked as [the reach check](#the-reach-check)
says. A tracker on a host where its repository has no account isn't used: the run goes on
untracked, and says to connect it. Azure Boards act with the account of a repository connected
in that project.

The [privacy guard](lifecycle.md#the-trackers-privacy-guard) refuses a tracker more people can
read than a repository the run works in, or one on another host than the repository's that it
isn't mapped to: at the plan check, as an error with its fixes, and again, with who can read
both read again, when the run starts, resumes or goes on after a restart.

## Issues and their accounts

An issue that a draft, a plan's `issue=` or `track:`, or [Lead](lead-sessions.md#issues-in-a-project)
names is read with the account connected to its repository, on that repository's host. For
`corp.ghe.com/acme/app#497`, or its URL `https://corp.ghe.com/acme/app/issues/497`, that is the
account `acme/app` was connected to on `corp.ghe.com`, not the profile's GitHub account on
github.com. `owner/repo#N` that names a repository of the plan's `project:` is read the same
way, on that repository's host, and the same `owner/repo` and number on another host is another
issue. An issue of a repository with no connected account on its host isn't read: the draft
or the plan check says to connect it, and nothing is taken from another host instead. See
[which issue `issue=` and `track:` mean](plans.md#projects-an-app-of-several-repositories).

A run does the same with the issue of a step in another repository than its tracker's: it reads
it, comments on it, assigns it and closes it with the account of the issue's repository. Its link
as a sub-issue of the run's issue and its place on the board are made with the tracker's account.
When that account can't see the issue, they aren't made, and the run says so among its tracking
problems and goes on.

## In Settings

**Settings › GitHub and the tracker** has two cards for this. **Repository accounts** shows your
accounts per host: the GitHub CLI's logins, the tokens kept for repositories, and the Azure CLI's
account, each with the repositories mapped to it. Several accounts on one host are fine, each
with its own repositories; they show side by side. An account the GitHub CLI or the Azure CLI
hasn't signed in on this computer is marked **Not signed in here**. Under them, each repository
shows its one account. The profile's GitHub account (the **GitHub** card's **Change account**) is
the default for linking new repositories on its host. It isn't every repository's account: only a
repository connected to none uses it.

**Repository trackers** shows each tracker with the repositories mapped to it, and where each
repository's runs are tracked. The profile's tracker link (the **Tracker** card) tracks the runs
of the repositories on its host that have no tracker of their own.

**GitHub events** shows, for each linked github.com repository, whether the boss
[listens to its events](github-events.md#what-settings-and-proofkin-doctor-show) (one forward
for the whole boss and its workers): since when, from the forward's ready line, and the events
heard, or that it looks instead and why (no gh webhook extension, the account
can't manage the repository's webhooks, another agent holds the forward, the forward isn't
ready yet, GHE.com or Azure Repos).
**Change** on a repository's account sets it. It offers the accounts of the repository's host and
a token. The account must reach the repository first, as Connect checks it
([The reach check](#the-reach-check)). If it can't, Change is refused with the reason, and the
repository keeps its account. **Change** on a repository's tracker sets it: its own issues (on
Azure Repos, its project's Azure Boards), a GitHub repository's issues such as a tracker other
repositories share, an Azure DevOps project's Azure Boards, or off, as
`proofkin tracker link <tracker> --repo <repository>` does. Each tracker acts with its own
repository's account. A tracker that more people can read than the repository is refused: a
public tracker for a private or internal repository, or an internal tracker for a private one. A
tracker whose visibility can't be read is refused too. The dialog then shows why, with its fixes:
**Track it in its own issues** or **Don't track its runs**, each a click.

When the plan check refuses where a plan's run would be tracked for the same reason, its error
offers **Don't track this run** and **Change its tracker in Settings**, which opens Repository
trackers.

The web UI uses these endpoints:

- `GET /api/repo-accounts` returns `hosts` (each host's `accounts`: `kind`, `login`,
  `signed_in`, `default` and `repos`), `repos` (each repository's `account`, `by_default` and
  `tracker`, and for one linked on GitHub, `merge_after_peer_review` and
  `peer_review_limit_minutes`, whether its merges
  [wait for a worker's review](pull-request-steps.md#merge-only-after-a-workers-review) and how
  long), `trackers`, `default`, the profile's GitHub account, and `events`, each
  subscribed repository's GitHub events (`repo`, `state` `listening` with `since` and `heard`,
  or `looking` with `why`, `says`, `detail` and `fix`). It returns the last snapshot without
  waiting for the account checks. `state_at_ms` says when it was read and `state_refreshing`
  whether a refresh is running. Until the first read finishes, `state_at_ms` and `default`
  are null and the lists are empty. A read starts a background refresh when the snapshot is
  30 seconds old, or immediately with `?refresh=1`. Neither waits for the refresh.
  The page's `repo-accounts` event delivers a changed snapshot in `accounts`.
- `POST /api/repo-accounts/account` with `{repo, account, token}` takes the account as
  `/api/repo-connect/account` does (see [Connect a repository](connect-repository.md#the-agent-api)).
- `POST /api/repo-accounts/tracker` with `{repo, tracker, project, account}` takes what
  `proofkin tracker link` takes with `--repo`, `--project` and `--account`.

Each refusal answers 400 with `{"error": ...}`.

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
