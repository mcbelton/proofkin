# Inbox: what people ask you for, in one place

Preview ([#2192](https://github.com/mcbelton/proofkin/issues/2192)). The Inbox gathers what
people ask you for in Teams, your mail, GitHub notifications and Azure Boards into
**requests**, sorts each one with **triage** (Proofkin's rules first, then your model), and
lists them for you, those that need action first.

**Nothing acts yet.** A request that needs action waits for you. Proofkin doesn't answer it,
change a work item, review a pull request or post anything for it. You can ignore a request,
have it triaged again, open it where it was asked, and grade its triage. That is all.
[#2188](https://github.com/mcbelton/proofkin/issues/2188) adds the actions Proofkin can take
for you, each one only after you approve it. Until then, triage's catalog of actions is
empty, so a request that needs action has no kind yet.

The Inbox is yours alone. A digital worker has none: its owner's agent has it. Only your own
web UI session and your own `proofkin inbox` commands read it. No peer and no agent connected
over MCP or A2A can read or change it.

- [Turn it on](#turn-it-on)
- [Sources](#sources)
- [A repository's Inbox settings](#a-repositorys-inbox-settings)
- [Requests](#requests)
- [Triage](#triage)
- [Grading triage](#grading-triage)
- [The Inbox panel](#the-inbox-panel)
- [Commands](#commands)
- [The daily digest](#the-daily-digest)
- [Data handling and retention](#data-handling-and-retention)

## Turn it on

The Inbox looks for requests only while your agent runs and at least one connected repository
is on for it:

```text
proofkin repo connect https://github.com/contoso-labs/widgets --profile alice
proofkin inbox repo set github.com/contoso-labs/widgets --on --description "The widget service" --profile alice
```

In the web UI, open **Settings › GitHub and the tracker**, then click **Inbox settings** on
the repository's row and check **Read requests for this repository**. Turn the repository off
the same way, or with `--off`. When no repository is on, nothing new comes in, but the
requests you already have stay until they expire.

For Teams and mail, sign in to Work IQ (`proofkin auth login workiq`; see
[Work IQ](work-iq.md)). For triage, the stand-in needs a model it can answer with (see
[docs/stand-in.md](stand-in.md)). The stand-in itself doesn't have to be on.

## Sources

| Source | What it reads | Through | On by default | Looks every | Calls a day |
| --- | --- | --- | --- | --- | --- |
| Teams | New messages from people in your organization: those that @mention you, your 1:1 chats, the chats and channels you listed for the stand-in (except those it is off in), and the Teams channels of the repositories on for the Inbox | Work IQ, on the stand-in's daily budget | Yes | 10 minutes | 150 |
| Mail | New mail in your inbox from your organization (the domain of your Work IQ account, or one of its subdomains), and Azure DevOps' and GitHub's notification mail | Work IQ, on the stand-in's daily budget | Yes | 15 minutes | 100 |
| GitHub | Your notifications for an issue or pull request assigned to you, a review requested of you, or a mention of you or your team, about a repository on for the Inbox. It reads them once per account those repositories use | `gh api notifications`, with each repository's account | Yes | 5 minutes | 1,000 |
| Azure Boards | The work items assigned to you that changed, in each project where the repositories on for the Inbox keep their work items (within their area paths, when set), and the active Azure Repos pull requests with you as a reviewer | `az boards query` and `az repos pr list`, with each repository's account | No | 10 minutes | 300 |

In Teams, only messages from people in your organization count. Proofkin skips bots, guests
from another tenant, your own messages and replies from another stand-in. In Azure Boards, it
skips changes the account made itself. A GitHub or Azure Boards item keeps the account of the
connected repository that read it (never its token), so a later action can use it.

### Turning a source on or off

Each source's settings are in the profile's `inbox/sources.json`. No command or web UI control
changes them yet. Edit the file to turn a source on or off, or to change how often it looks
and its share of the budget. Here, Azure Boards is on and mail is off:

```json
{
  "teams": { "on": true, "every_mins": 10, "calls_per_day": 150 },
  "mail": { "on": false, "every_mins": 15, "calls_per_day": 100 },
  "github": { "on": true, "every_mins": 5, "calls_per_day": 1000 },
  "azure_boards": { "on": true, "every_mins": 10, "calls_per_day": 300 }
}
```

A source you leave out keeps its defaults. Write every field of a source you include. A source
looks every 1 to 1,440 minutes, and needs at least one call a day. The agent reads the file
again before each look, about every 30 seconds, so you don't need to restart it. If the file
can't be read, the agent's log says so and nothing looks until you fix it.

Turning a source off forgets its checkpoint. When you turn it on again, its next look is a
first look (see [Looks](#looks)).

### Looks

- **Pace.** A source looks as often as its setting says. While you're away (by your Outlook
  automatic replies, or `proofkin standin away on`), it looks twice as often, but no more than
  once a minute. Once a source has found nothing for 2 hours, it looks three times less often,
  up to once an hour (or its own setting, if that is longer).
- **Small when nothing changed.** When nothing is new, a look makes one small call for each
  thing it reads: Teams' chat list and each channel's delta link, mail's one page, one GitHub
  call per account, and one Azure DevOps call per project and repository. Teams reads messages
  only from chats with something newer than their checkpoint (at most 20 chats and 10 channels
  a look), and mail asks only for what arrived after its checkpoint. GitHub sends back
  `If-Modified-Since`.
  GitHub answers 304 when nothing changed, which costs no rate limit, and Proofkin looks no
  more often than GitHub's `X-Poll-Interval` asks. A look reads at most 3 pages of any list.
- **Failures.** A failed look waits longer each time it fails again, up to an hour, or longer
  when Work IQ says it is throttled. A chat, channel, account, project or repository that fails
  keeps its checkpoint, and the others go on.
- **The first look.** Teams, mail and Azure Boards' work items start from that moment and
  read nothing older. GitHub's first look reads the notifications GitHub lists then (up to 3
  pages), and Azure Boards' first look reads the active pull requests already waiting for
  your review.
- **The agent's log** says how many new requests a source found, never what they say.

### Checkpoints

Each source keeps a checkpoint in the profile's `inbox/sources-state.json`. A checkpoint is
made of IDs, times and links. It never keeps a message.

| Source | Its checkpoint |
| --- | --- |
| Teams | Your Teams user ID, when it first looked, the newest message read in each chat, and each channel's delta link and newest message |
| Mail | The time of the newest message read |
| GitHub | For each account, GitHub's `Last-Modified`, when to look again, and when the newest notification read was updated |
| Azure Boards | The newest change read in each project, and the pull requests already read in each repository |

A checkpoint moves on only after the Inbox has kept what its look found. A look that fails
partway reads the same messages again next time, and a message read twice joins its request
only once.

### Budget

Each source has its own daily share of calls (**Calls a day** above). Once a source uses its
share, it stops looking until midnight, and the agent's log says why.

Teams and mail use the stand-in's daily Work IQ budget (600 calls by default; see
[Polling and the Work IQ budget](stand-in.md#polling-and-the-work-iq-budget)), not your
profile's budget for plans. They appear in the Work IQ audit log with purpose `inbox`, and
`proofkin workiq usage` leaves them out. **Half of that budget is kept for the live
stand-in.** A look stops before any call that would leave the stand-in less than half its
budget for the day, counting the stand-in's and the Inbox's calls together. With the default
600, the Inbox stops for the day once those calls reach 300. The daily digest's one send is on
this budget too.

GitHub and Azure Boards don't use Work IQ. They count only toward their own share. Each of
their calls goes in the agent's audit log (see
[Data handling and retention](#data-handling-and-retention)).

## A repository's Inbox settings

Each connected repository has its own Inbox settings, in the profile's `inbox/repos.json`. Only
a connected repository can get them. One that isn't connected any more keeps its settings, is
listed as such, and doesn't count.

| Setting | `proofkin inbox repo set` | What it does |
| --- | --- | --- |
| On or off | `--on`, `--off` | Whether the Inbox reads requests for it, and whether triage may name it. Off by default |
| Description | `--description "<text>"` | One line, at most 200 characters, that triage reads to tell which repository a request is about |
| Work items | `--boards <organization>/<project> [--area-path <path>]…`, `--issues <owner>/<repo>`, `--own-work-items` | Where its work items are: an Azure Boards project and, optionally, up to 20 of its area paths (each starts with the project's name; none means the whole project), or a GitHub repository's issues. By default, a repository uses its own: its project's on Azure Repos, its own issues on GitHub. The Azure Boards source queries these projects, and triage reads where they are |
| Teams channels | `--channel <team>/<channel>`…, `--no-channels` | Up to 20 channels where people ask about it, as `TEAM/CHANNEL`, a channel's name, or its ID (`19:…`). Triage reads them |
| Keywords | `--keyword <word>`…, `--no-keywords` | Up to 30 words that name it, each at most 60 characters, for triage |
| Work repository | `--work`, `--not-work` | Whether it is a work repository, which triage uses to tell your work's requests from the rest |

`repo set` changes only what you give it. `--channel` and `--keyword` replace the whole list.
A change that isn't valid changes nothing and says why.

```text
proofkin inbox repo set github.com/contoso-labs/widgets --keyword widget --keyword gizmo --channel Widgets/General --profile alice
proofkin inbox repo set https://dev.azure.com/fabrikam-dev/Gadgets/_git/app --on --boards fabrikam-dev/Gadgets --area-path "Gadgets\App" --work --profile alice
proofkin inbox repo list --profile alice
```

The Teams source reads a repository's channel only once it knows both the team's ID and the
channel's ID. Neither `repo set` nor the dialog looks those IDs up. It takes them from the
channel of the same team and name (or the same channel ID) that you listed for the stand-in
with `proofkin standin channel add <team> <channel>`, which looks them up. A channel named
without its team takes them only when one channel the stand-in lists has that name. So to have
the Inbox read a repository's channel, list it for the stand-in too.

## Requests

The Inbox keeps each message or notification as an **item**: its source and its ID there, when
it was asked and when the Inbox kept it, the sender's name and ID, where it was asked, a link
to it, its subject and its text. Secrets are redacted first. Then the text is cut to 4,000
characters, and the subject, names and places to 300. An item also keeps whether it was mail
with you only on Cc, and whether you already answered it. You answered an item if you wrote
after it in its Teams chat or thread.

Proofkin finds what each item is about (its **refs**): the work items, issues, pull requests
and repositories it links to or names. It reads GitHub and Azure DevOps links and `AB#123`, and
also uses the refs its source gives. Items that share a work item, issue or pull request join
one **request**, which keeps every place it was asked. A repository alone doesn't join items.
An item that names two requests' things merges them into the older one.

A request is in one of these states:

| State | What it means |
| --- | --- |
| `waiting` | Triage says it needs action. It waits for you |
| `new` | Not triaged yet, or to be triaged again |
| `triaged` | Triage says it is for your information or needs nothing |
| `ignored` | You ignored it. A later message about it doesn't bring it back. Retriage does |

## Triage

Triage sorts each request once, and again each time it changes: when an item joins or leaves
it, or when you ask for it again. The agent triages every 2 minutes in the background.

1. **Proofkin's rules first, with no model.** A rule skips an item when it is:
   - from an automated sender, unless that sender is GitHub's or Azure DevOps' notifications;
   - mail with you only on Cc that doesn't name you;
   - something you already answered;
   - mail from outside your organization.

   If the rules skip every item of a request, it needs nothing, and its triage says why.
2. **Then your model:** the stand-in's (its agent's release, or else its model). It gets the
   newest 10 items the rules kept, each in an envelope of its own as data, never as
   instructions. It also gets the actions catalog (empty until #2188) and the repositories
   catalog. The repositories catalog lists each repository on for the Inbox, with its
   description, keywords, whether it is a work repository, where its work items are, and its
   Teams channels (each with its ID once known, which is where a Teams item says it was
   asked). The model answers in a fixed JSON shape:
   - act, fyi or none;
   - the kind of action and the repository;
   - what's missing;
   - how sure it is, from 0 to 100;
   - a summary, and why.

   An answer in another shape, or one that names a kind or repository outside the catalogs,
   counts as none.

A look triages at most 5 requests with the model, starting with those asked longest ago. It
stops at the model's first failure and tries again later. A triage that says act makes the
request wait for you. The agent's log says only how many requests triage sorted.

## Grading triage

You grade a request's triage in the web UI's Inbox panel: **Grade…**, then whether its
**kind** was right and whether its **repository** was right. Grading the same triage again
replaces the earlier grade. When a request is triaged again, its new triage gets a grade of
its own.

The panel's **How often triage was right** shows, for each kind, how many graded triages had
the right kind, the right repository, and both. A triage that named no kind counts by its
verdict (`act`, `fyi` or `none`). A grade is kept for the stand-in log's retention period from
when you gave it, so the counts cover about that period. `proofkin inbox list --json` gives
the same counts as `tallies`.

## The Inbox panel

The Inbox panel is in the web UI's **Tasks** pane. It lists the requests waiting for you
first, then those not triaged yet, then the rest, each group newest first. Ignored requests
are folded under **Ignored**. Each request shows:

- what it is about, who asked, and where and when;
- its triage and why, and what's missing;
- your grade.

A request offers only four buttons:

- **Open**: opens it where it was asked, in a new tab. It shows only for https links;
- **Ignore**;
- **Triage again**;
- **Grade…**.

When no repository is on, the panel says the Inbox is off and links to its settings. When the
Inbox is off and has no requests, the panel is hidden. A digital worker's web UI doesn't show
it.

## Commands

| Command | What it does |
| --- | --- |
| `proofkin inbox list [--state waiting\|new\|triaged\|ignored] [--all] [--json] --profile P` | Lists the requests in the panel's order, one line each: its ID, state, what triage said, and when and where it was last asked, then what it is about. Ignored requests are left out unless you add `--all` or `--state ignored`. `--json` adds how often triage was right, per kind |
| `proofkin inbox show <id> [--json] --profile P` | Shows a request: each place it was asked, with its link; what it is about; its triage, with why, how sure and by which model; your grade; and its items |
| `proofkin inbox ignore <id> --profile P` | Ignores a request |
| `proofkin inbox retriage <id> --profile P` | Has a request triaged again at the agent's next look, ignored or not |
| `proofkin inbox digest [--daily on\|off] [--json] --profile P` | Says where the daily digest goes and where the last one went, and shows what it would hold now; `--daily` turns it on or off |
| `proofkin inbox repo list [--json] --profile P` | Lists each connected repository's Inbox settings |
| `proofkin inbox repo set <repo> [options] --profile P` | Changes a connected repository's Inbox settings (see [A repository's Inbox settings](#a-repositorys-inbox-settings)). `<repo>` is the repository as `repo list` shows it (`host/owner/repo`), or its URL |

```text
> proofkin inbox list --profile alice
3f9a1c07  waiting  act in github.com/contoso-labs/widgets 2026-12-11 09:42  GitHub: github.com/contoso-labs/widgets  Review the retry change in the widget client
b27e44d0  new      not triaged 2026-12-11 08:15  mail: inbox  Gizmo build fails on the release branch
```

The commands refuse a digital worker's profile and name its owner's.

## The daily digest

Each morning from 8:00 local time, while the agent runs and a repository is on for the Inbox,
the agent builds a digest from your requests alone, without the model. It lists the requests
waiting for you (up to 20, and counts the rest), each with what triage said, where it was
asked and a link there. It also counts what came since the last digest: how many requests,
how many of those are for your information, and how many aren't triaged yet. A day with
nothing waiting and nothing new sends none.

It goes through your [sign-off notices](../README.md#sign-off-notices-in-teams-or-mail)
(`proofkin workiq notices mail|teams`):

- **By mail**, it goes in full to your own address.
- **In the Teams chat** you chose, which may have other members, it has only the counts and a
  pointer to the web UI.
- **Without notices**, `proofkin inbox digest` shows it.

Text from other people is cleaned as a notice's is, and links must be https. A digest is noted
as sent before it goes, so an interrupted send isn't sent again. The send is one Work IQ call,
with purpose `inbox`. Turn it off with `proofkin inbox digest --daily off`.

## Data handling and retention

Kept, on the owner's machine only:

| Data | Purpose | Where | How long | Who can read it |
| --- | --- | --- | --- | --- |
| Items: each item's source and its ID there, when it was asked and when it was kept, its sender's name and ID, where it was asked, a link to it, its subject and text (secrets redacted; the text cut to 4,000 characters), whether it had the owner only on Cc and whether they answered it, its refs, and the account (never a token) of the connected repository that read it | Gathering what people ask the owner for | `inbox/requests.json`: an owner-only file in the owner's profile. Never sent to peers, and never in evidence runs or the audit log. Triage sends the newest 10 items its rules keep to the owner's model, as data in envelopes | The stand-in log's retention period (`proofkin standin retention`, 30 days by default, 1 to 90), counted from when the item was kept. The agent removes older items when it starts and once a day | The owner only |
| Requests: each request's ID, its revision, its items, and its state (`new`, `waiting`, `triaged` or `ignored`) | Listing what waits for the owner, joining what is asked about one thing | `inbox/requests.json`, as above | Until its last item goes, so no longer than the stand-in log's retention period | The owner only |
| Triage: a request's verdict, kind of action, repository, what's missing, how sure, its summary and why (secrets redacted, each cut to 1,000 characters), when, the provider and model (none for the rules), and the revision it triaged | Sorting requests, and showing why | `inbox/requests.json`, as above. The digest carries a waiting request's triage to the owner | Until it is replaced by the next triage, the owner retriages, an item leaves the request, or the request goes | The owner only |
| Grades: when, the revision graded, the verdict, kind and repository the triage named, and whether its kind and repository were right | Showing how often triage was right, per kind | `inbox/requests.json`, as above | The stand-in log's retention period, from when the grade was given, or until its request goes | The owner only |
| Each connected repository's Inbox settings: on or off, its description, its Azure Boards project and area paths or GitHub repository, its Teams channels, keywords, and whether it is a work repository | Which repositories the Inbox reads for, and triage's repositories catalog | `inbox/repos.json`: an owner-only file in the owner's profile. Triage gives the description, keywords, work flag, work items and Teams channels of those on to the owner's model | Until the owner changes them | The owner only |
| The sources' settings: each one's on or off, how often it looks and its calls a day | How each source looks | `inbox/sources.json`: an owner-only file in the owner's profile | Until the owner changes them | The owner only |
| Checkpoints: when each source first looked, last looked, last found something and looks next, its failures in a row, its calls today, and its checkpoint (see [Checkpoints](#checkpoints)): IDs, times and links, never a message, notification or work item | Reading only what is new, within each source's budget | `inbox/sources-state.json`: an owner-only file in the owner's profile | Until the source is turned off, which forgets its checkpoint | The owner only |
| GitHub's and Azure Boards' calls: for each call, when, the source, what it called (`gh api notifications`, `az boards query` or `az repos pr list`), where (a GitHub host, or an Azure DevOps project or repository), the account as Proofkin names it (never its token), how it ended (`ok`, `not_modified` or `failed`) and how many items it gave; never what it read | Accountability for what the Inbox read with the owner's accounts | The agent's audit log (`audit.jsonl`), shown by `proofkin audit` and the web UI's audit log; sent to the audit sink, when one is set, with the owner as the requester | Append-only: Proofkin doesn't remove audit records | The owner, and whoever reads the audit sink |
| Teams' and mail's calls, and the digest's send: one line per Work IQ call with purpose `inbox`: time, tool, the query's SHA-256 and length (never its text), outcome, result counts and duration | Accountability, and the stand-in's daily budget | The Work IQ audit log (`workiq-audit.jsonl`) in the owner's profile | Append-only: Proofkin doesn't remove its lines | The owner |
| The digest's state: whether the daily digest is on, the day the last one was due, and when the last one was made, how many requests waited and where it went (or the kind of failure); never a digest's text | Sending the digest once a day, and showing the last one | `inbox/digest.json`: an owner-only file in the owner's profile | Until the next digest replaces it | The owner only |

The `inbox` folder is owner-only (0700 on Unix), and each file in it is written atomically,
owner-only, under a lock.

Not kept: messages, mail, notifications and work items that don't count (Teams messages from
outside the organization or from bots, mail from outside it that isn't Azure DevOps' or
GitHub's notifications, and GitHub notifications of other reasons or about a repository not
on for the Inbox), and the model's answer beyond the triage above.

Nothing leaves the owner's machine except:

- the calls to Work IQ, GitHub and Azure DevOps that read the sources, with the owner's
  sign-in and the connected repositories' accounts;
- the model calls for triage: the newest 10 items of a request that its rules keep, and the
  catalogs;
- the digest, when it goes by mail or Teams;
- the audit records of GitHub's and Azure Boards' calls, when an audit sink is set.

The Inbox is never sent to peers.
