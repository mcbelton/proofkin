# Web UI

Add `--ui` to any agent to drive it from a browser instead of the terminal prompt:

```powershell
proofkin --name me --providers copilot --serve --ui
# web UI: http://127.0.0.1:53817/#t=3f9c…   (opens in your default browser)
```

From another terminal, open the running agent's UI by profile (the name passed to
`--profile`, or `--name` if you left `--profile` out). This also works when the agent was
started with `--no-open` or runs in the background:

```powershell
proofkin open --profile me
proofkin open --profile me --print   # prints the private link instead
```

If the agent isn't running with `--ui`, `proofkin open` tells you how to start it.

**Get started.** While the agent has no linked repository or shared folder, the web UI opens
**Get started** (`#start`): one page of steps from a model sign-in to the first plan on your
repository. Each step says in one line why it matters and shows whether it's done or what's
missing, with its action in place:

1. **Sign in a model provider**: Copilot, Claude or Codex, checked as `proofkin doctor` does.
   Copilot signs in here with an account of the GitHub CLI; Claude and Codex from a terminal.
2. **Sign in to GitHub**: an account of the GitHub CLI, with the `repo` and `workflow`
   scopes. **Grant** (such as **Grant workflow**) asks GitHub for the scopes it lacks.
3. **Link a repository**: type `owner/repo` or search among your 100 most recently pushed
   repositories, or share a folder on this machine, with its checks (`NAME=COMMAND` lines).
   **A new GitHub repository** opens [New repository](lifecycle.md#new-repository-starting-an-app)
   instead: its starter brings its checks and CI, and nothing is created until you confirm.
   Once a folder is linked, the step counts its checks where they run: its own on this
   machine, and those of your connected workers' folders of its name or repository, each
   place named with its checks. A folder with no checks here or on a worker leaves the step
   open, with **Add checks in Settings**.
4. **Choose where work runs**: this machine, with its limits, or **Invite a worker…** (the
   machine invite of Settings). Its workers are the connected coding peers (those with a
   folder to work in); offline ones are named apart, and Microsoft 365 digital workers aren't
   listed.
5. **What do you want to build?**: **Open in Lead** opens Lead on the repository with
   your text in the message box. Send it, and the lead drafts the first plan.

For a GitHub or Azure DevOps repository, [Connect a repository](lifecycle.md#connect-a-repository) on
Settings › GitHub
(or `proofkin repo connect`) does more than step 3: it clones the repository on your digital
workers, finds its checks, drafts its skill, finds its CI and offers a first plan, each with
your OK. Step 3 counts only this agent's own folders, so it stays open after that.

Nothing is signed in, linked or chosen until you click. Leave the page whenever you like:
**Get started** at the top brings it back until its steps are done. Its API is
`GET /api/start` (the steps, from their last state, with `state_at_ms` and
`state_refreshing`: see [Slow endpoints](#slow-endpoints-answer-from-their-last-state)),
`PUT /api/start/machine` (`{"here": true}`),
`GET /api/start/repos?q=` and `POST /api/start/folder` (`{"name", "path", "checks"}`).
The page opens at once with the steps as last worked out (for up to 5 seconds), and they are
worked out again in the background, with the GitHub CLI's accounts (`gh auth status`). The page
reads its steps only while it is shown and its tab is visible: as it opens, at once when a
sign-in, a linked or shared folder or a peer joining changes them (the live `start` event), and
every 30 s otherwise. Moving between other views doesn't read them, so **Get started** at the top
reflects the steps as of the page's load or your last visit. `GET /api/start` says when the steps
were worked out (`state_at_ms`, null until the first time) and whether a refresh runs now
(`state_refreshing`); `?refresh=1` starts one at once (#3180).

**Set up more**, Get started's second part, is a checklist of what the agent can do besides
building: **Work IQ and Microsoft 365**, the **Stand-in**, **Digital workers**, **MCP
servers**, **Remote access**, **Peer approvals** (this agent approving your peers' pull
requests), **Schedules** and **Plan conventions**. Each says whether it's set up, read from
this agent's own settings as Settings shows them (*Set up: Offered: workiq in app*), or what
it still needs (*Needs: a peer on the allowlist to review for …*). Its **Set up** button
(**Change** once it is) opens its guided steps above its settings page (the main page for
schedules), and each step clicks or focuses that page's own control: the Work IQ card's
**Sign in…**, the Stand-in's **Set up…**, **New worker**, **Plugins & tools** at its MCP
servers, the Dev Tunnel card's **Set up** and **Start**, **Add peer** and the **Pull request
reviews** form, **Plan** mode and **Schedule…**, or **Link repo**. A step whose control
isn't on its page yet (Schedule… before Plan mode) waits for the step before it, and done
steps are ticked. **Back to Get started** returns to the list. Plan conventions come from each
linked repository's `.proofkin/plan-conventions.md`
([docs/plan-conventions.md](plan-conventions.md)): a linked folder in `/api/state` says
`plan_conventions` (`{"kept": true}`, with why each key left out is in `skipped`, or why the
file is left out), and Settings › Shared folders shows it on the folder's line.

In a terminal, `proofkin start --profile me` shows the same steps and asks for what's
missing. `proofkin start --profile me --repo owner/repo [--as NAME] [--check NAME=COMMAND …]`
asks nothing, for scripts. If the profile has no GitHub account, it uses the GitHub CLI's
active account on the repository's host. It links the repository with its checks, leaving
one linked already as it is, and runs the work on this machine unless the profile has a
worker. Then it prints each step. The [guide](get-started.md) walks through it all.

Each start makes a new link. A tab that opens it keeps its own sign-in across agent
restarts, until the tab goes unused for 7 days or the profile forgets that sign-in.
The agent reuses the profile's UI port after the first start unless you choose a
new one with `--ui-port`. If another program has taken that port, the agent uses a free
one and says so. If the port changes, open the current link to use the new
address. Tabs opened before the UI kept sign-ins across restarts need the new link once.

When a tab reconnects after its agent restarts on a different Proofkin version, it
reloads to use the updated UI. If you have unsaved text in a message, the plan editor,
or an open dialog, the tab keeps it and shows the new version with a **Reload** button.
Finish editing first, or choose **Reload** and confirm that you want to discard the text.
A restart on the same version refreshes the tab's state without reloading the page.
Tabs opened before this feature was added need one manual reload to get it.

**Pause live updates, and how fresh the page is**
([#2619](https://github.com/mcbelton/proofkin/issues/2619)). **Pause live updates**, at the
top right, holds what comes in for the feed, Tasks and Evidence runs, so the lists stay still
while you read them; the running times in Tasks stop too. While it is pressed, the button and
each of those parts say how many updates wait (*Paused · 3 updates waiting*). Your own message
in the feed and the Ask conversation still show. Press it again to resume: what waited shows,
in the order it came. The pause is the tab's own and ends when the page reloads. Unpaused, each
part says when it last changed (*Live · updated just now*, then the time). When the page loses
its connection to the agent, the cards stay, each part says *Last seen* with the time, and a
banner under the top bar says **Lost contact** and *Reconnecting…*; the agent's tasks haven't
failed. The banner goes once the page has the agent's state again.

**The first view draws in stages** ([#3688](https://github.com/mcbelton/proofkin/issues/3688)).
After the feed, the browser gets a turn to handle input before drawing the connected peers,
and another before drawing Tasks. Each pane uses the latest updates when it draws, without
moving the focus out of the message box.

**Live updates draw once a frame** ([#3184](https://github.com/mcbelton/proofkin/issues/3184)).
When many updates come at once, as when a plan starts many steps, Tasks, the connected peers,
the Inbox, Needs you and the stand-in are each drawn once for the lot, not once for each update.
A part you can't see isn't drawn until it shows: a collapsed pane, a closed section, or the
whole page while its tab is in the background. Its counts, such as on a collapsed pane's head,
still change. When it shows again, it is drawn once, with the latest. In the connected peers,
Needs you and the stand-in's Messages, a change to one peer, item or message draws only its own
row: the others stay as they are, and so do the focus and where the list is scrolled. Needs
you's **N more** draws its items only once you open it, 25 at a time with **Show N more**.

**Dialogs load on first use** ([#3595](https://github.com/mcbelton/proofkin/issues/3595)).
The page adds a dialog's controls the first time you open it. Closing and reopening it
reuses the same form, so fields that kept your input before still do.

**Tasks draws a page of each group, and only the cards that change.** Each group of Tasks
(Needs you, Running, Waiting, Not started, Done, Failed, Cancelled, Ended before today) shows
its first 4 cards, with **Show more** for the next 4, so the page stays small however many
tasks the agent keeps. A collapsed group draws its cards when you expand it, and a plan's
**Steps** list when you open it; while the find bar
searches, every card is drawn, so it finds what the others hold. A running task's progress draws
its own card again, and only it: the other cards stay as they are, and so do the focus and
where the list is scrolled.

**Tasks keeps your place** ([#5173](https://github.com/mcbelton/proofkin/issues/5173)). When you
have scrolled down, the first card in view stays where it is on the screen as cards above it
come, go or grow. At the very top, new cards show as they come, unless the focus or text you
selected is in a card.
The focus stays on the control
you were on, or goes to the card's heading if that control is gone. Changes elsewhere, such as
to a peer, leave the cards as they are, with the text you selected and what you opened.

**A change redraws only its own row** ([#3184](https://github.com/mcbelton/proofkin/issues/3184)).
The Inbox, the feed and the Lead conversation keep each row's element while what it shows stays
the same. When one request or message changes, only its row is drawn again; the others, the
focus and where you have scrolled to stay put. If the focus was in the row that changed, it
moves to the same control in its new row. The Inbox's selected request keeps its reading pane
too, with any part of it you opened, until that request or what its pane shows changes. Long
lists are drawn a page at a time:

- **The Inbox** draws up to 50 rows at a time. The main list and the Snoozed, Ignored and
  Archived folds each have their own **Show more**. Paging one doesn't page the others.
  A row that is selected, checked or has the focus stays drawn.
- **The feed** draws its newest 100 items. **Show more** at its top, or scrolling up to it,
  first draws the next 100 the page already holds, then reads earlier ones from the agent.
- **The Lead conversation** draws the 20 messages it read, and **Show earlier** reads the
  next 20.

**A button stays busy, or says the request took too long**
([#2020](https://github.com/mcbelton/proofkin/issues/2020),
[#3496](https://github.com/mcbelton/proofkin/issues/3496)):

- **Why.** The page can't tell whether the agent is still working or the browser hasn't sent
  the request yet. All tabs share 6 connections to the same address. A request that finds none
  free waits in the browser, and its button stays busy (*Saving…*) until one is.
- **A shown tab holds one stream, a hidden tab none.** A shown tab of the web UI keeps one
  live stream open, `GET /api/events`, which carries the private chat's messages too. When the
  tab is hidden it closes the stream and holds no connection. Shown again, it opens the stream
  and catches up: it reads again the state, the skills, the private chat's messages and the
  open conversation, so it shows what changed while it was hidden. For the Inbox and the
  stand-in's log, queue and digest, it asks only for what changed since the versions it has
  ([Changes drive the updates](#changes-drive-the-updates-not-a-timer)). A tab opened in the
  background opens its stream once it's shown, and a stream that reconnects after an error
  catches up the same way.
- **A change with no answer in about 15 s**, such as a save, gets its button back and says
  **The request took longer than 15 seconds. Check the result before trying again.**
  Changes known to take longer wait up to 10 minutes: a model drafts, checks or answers,
  the agent reaches GitHub, Git, Microsoft 365, a tunnel or a peer, it resumes a run (which
  waits up to 10 s for peers to reconnect, then checks the plan), or the request uploads images.
  **Try again now** waits as long too
  ([#4431](https://github.com/mcbelton/proofkin/issues/4431)): the boss answers it within a few
  seconds, but it may wait in the browser first. Trying a folder's checks
  waits as long as the checks run. Until then their buttons stay busy. The page's own reads,
  such as its state and health, have no limit: a busy agent may take longer than 15 s to answer
  them, and the page waits for it.
- **What to do.** The page cancels the request, but the agent may already have received it.
  For example, if you see **The draft took longer than 10 minutes**, check the factory's
  agent list before creating the same draft again.
- **Agent factory** ([#3496](https://github.com/mcbelton/proofkin/issues/3496)): the page
  waits for the boss to accept a [background job](agent-factory.md#2-templates-and-drafts),
  not for the model to finish, so the message names only that wait.

To sign out every tab, run `proofkin open --sign-out --profile me`, even if the agent
is stopped. It says how many sign-ins it forgot. Removing the profile's
`ui-sessions.json` also signs them out. Afterward, use the current link to sign in again.

- **Avatars**: every agent, digital worker, squad and factory agent has its own picture, a
  mirrored pattern on a two-color gradient drawn from its key. An agent's key is its
  endpoint id, so you see the same avatar for it in every agent's web UI, and a peer can't
  take another's by copying its name. A chat message shows the avatar of the peer it came
  from, and a sender's name that isn't the one you allowlisted it as says so (*belton-devbox
  (allowlisted as worker3)*). Agents are circles, digital workers and factory agents
  hexagons, squads rounded squares. A corner mark says what each is, from what your agent
  knows and never from a name: a crown for the boss, a person for another person's peer, a
  robot for a digital worker, a spark for a custom agent, a group for a squad. Agents on one
  machine share a machine's mark beside their names ([Avatars](avatars.md)). The header
  and the browser tab show this agent's own, with its mark, so tabs of a boss, its workers
  and a devbox are easy to tell apart.
- **Connected peers** with the providers they serve and how busy they are ("idle",
  "1/2 busy", "2/2 busy · 1 queued", "1/3 busy · 2 of 10 queued" for a peer that reports
  its queue limit, or "waiting on GitHub"), live. Hover for the counts, how many may wait
  and whether its queue is full, and your running tasks' latest progress; other agents'
  work is shown only as counts.
  A peer with a queue and free slots of its own says what holds the next queued task, after
  its counts: "1/4 busy · 1 queued: waiting for memory", "waiting for disk" or "machine at 5
  of 5" (the machine's task budget, shared by the peers on it). When several hold the queue,
  the badge gives the one that holds the next queued task and the tooltip lists the others.
  The peer itself says what holds its queue, whoever's tasks wait there; one on an older
  release, or one that withholds its machine's readings, says it only of your own tasks.
  Busy processors ("waiting for CPU") and full check slots ("waiting for a check slot") hold
  a machine's checks, not its queued tasks, so the tooltip gives what the peer says holds the
  checks waiting there apart, after "Holding its machine's checks". A peer on an older release
  doesn't say it. The squad's line, and a queued step's card and
  plan graph in **Tasks** ("Waiting for memory", "Waiting: machine at 5 of 5"), use the same
  words. A peer whose own slots are all busy, or that reports nothing holding its queue, shows
  only its counts, as in "4/4 busy · 2 queued".
  If an older peer reports no work but still has a task of yours, it says "waiting".
  A paused peer shows "paused · finishing 2" (for example), then "paused" when it has
  no work left. Hover to see who paused it; **Squads** shows the same state under a squad's **Members**.
  Without control permission, a peer card's **Pause**/**Resume** affects only work this
  agent sends to that peer, and **Pause** is shown only if it can take work from this agent.
  With permission its **Availability** menu offers **Online**, **Paused**, **Offline when
  idle** and **Offline now…**, each with a line on what it does to the work running there;
  what the peer is doing stays in the badge beside its name. It says e.g. "going offline
  when idle · 1 step left" while draining, and "offline at your request" afterward (or
  "offline (standby)" otherwise). **Offline now…** asks before stopping the named
  steps. A peer waiting to upgrade says how long it has waited and what holds it (**waiting
  3 h to upgrade to v0.56.24: step `review` of plan 2558 runs on it**), on its card and in
  **Settings › Peers**. The feed reports requests' outcomes and pauses or resumes that peers announce.
  The machine line names the peers that share the peer's machine and the tasks and checks
  running there, or waiting for a slot, with every count in its tooltip. A long description
  shows two lines, with **More**.
  Once peers report their machine, the list groups them by machine, each under a heading
  (**Machine 01234567**, the whole ID in its tooltip, then the machine's mark that its
  agents show beside their names) with its CPU use, memory available out
  of total, disk free (the fullest volume), tasks running out of its task budget, checks
  running out of its check slots (and how many wait), and a warning chip for each floor or
  ceiling crossed (*Disk under its floor: 6 GiB free, the floor is 10 GiB*). The machine this
  agent runs on says **Same machine as boss (this agent)**. Agents that
  report no machine come last, under **Machine not reported**. The headings are real
  headings for screen readers, the chips are text (never colour alone) and their colours
  meet WCAG AA in both themes.

  When the boss proposes other limits for a machine ([capacity](accounts-and-profiles.md#capacity)),
  the proposal shows once, with its machine, never on each of its peers: under the machine's
  heading here, and in the allowlist while that is sorted by **Machine**. It says what the boss
  saw, then what changes and what that costs (*The machine then runs at most 5 tasks at once
  (now up to 6)*).
  - **Apply…** opens a dialog that names the machine and each agent it changes, with its limit
    now and after, and the agents it leaves out, with why. Nothing changes until you choose
    **Apply to 2 agents** there, and an agent that connects after the dialog opened isn't
    asked. The card then says **Applied by you to office and office2**
    once no agent is left to ask; otherwise it says which took it and which didn't,
    with the reason, and **Apply…** asks only those left. Once the proposal is out of date for
    them, the card says why, without **Apply…**.
  - For an agent that doesn't let this one change its limits, the card gives the command to
    run on its machine instead. With no agent to ask, there is no **Apply…**.
  - **Dismiss** takes the proposal off.
- **Allowlist**: add a peer by pasting their ticket (optionally letting them delegate, with an
  hourly limit and an access level: read only, edit files, or full, and with their GitHub
  account, which [pull request steps](pull-request-steps.md)
  ask to review), change what one may do or its GitHub account (**Change…**: it stays
  connected), or remove one; changes are saved to the profile's `peers.json` and take
  effect at once (removed peers are disconnected). A new peer's defaults are said once, above
  the list; **Choose others in Add peer…** opens the form that sets them for one peer.

  The list has a compact row per peer, grouped by machine (#4448). Each group names its
  machine once (**This machine · 01234567** first, **Machine not known** last), with how many
  peers it has and how many are online; an offline peer stays with the machine it last
  reported. In a group, digital workers come first, then your peers, then other people's. A
  row says:
  - whose the peer is, and whether it is held or paused;
  - its state: *Connected · idle* or what it runs, *Offline since …*, or *Never seen*;
  - what it may do: **Chat only**, or **Runs tasks:** with its access, hourly limit and
    folders, and **M365** when it may receive Microsoft 365 content;
  - only for a grant that differs from its default, **Modified:** with the value and its
    **Reset**.

  Over more than five peers, a toolbar finds one:
  - **Filter by name**, and the chips **All**, **Connected**, **Offline**, **Runs tasks
    here**, **Paused** (held ones too) and **Modified** (a grant differs from its default).
    Each chip says how many peers it would show with what else is on. Connected and Offline
    together show both; any others must all match.
  - The total: *11 peers · 9 online*, or *3 of 11 peers · 1 online* while it filters.
  - **Sort** by **Machine** (the groups), **Name** or **Last seen** (connected ones first).
    The last two show one list, whose rows name their machine.
  - **Clear** resets them all. When no peer matches, the list offers it too.

  This browser remembers the filter, the chips and the sort, and live updates keep them. A
  link to a peer that they hide clears them.

  **Details** opens the rest under the row: each grant with where it comes from, its GitHub
  account, its Microsoft 365 labels, what its tasks used of this agent's accounts today and
  this month with its caps, when it is usually away, its typical check times, its machine's
  readings and its entry's last change. **Change…** is on the row; **More…** holds
  **Rename…**, **Caps…** (see [What peers' tasks use of your
  accounts](internet-p2p.md#peer-usage)), **Pause** or **Resume**, **Machine limits…**,
  **History…** and **Remove…**, which asks first. One that doesn't apply is off and says why.

  The feed reports a refused connection from an unknown peer once when it first tries
  after each agent start, then at most once an hour with a count of the retries. Choose
  **Ignore** next to **Allowlist…** to remove that peer's refusals from the feed and keep
  refusing it without notices. `proofkin peers ignore <id>` does the same on open pages
  and when you reload. `proofkin peers list` shows ignored IDs. Allowlisting a peer clears
  its ignore; existing refusal notices for a peer you haven't ignored stay in the feed,
  but lose their buttons.

  The same dialog sets a peer's Microsoft 365 grant, as `peers allow --m365` does: tick
  **Let this peer receive Microsoft 365 content (Work IQ)** and enter the sensitivity labels
  it may receive, comma separated (`unlabeled` allows content with no label; content without
  label information never goes to a peer), and tick **Its tasks may also use this agent's
  Work IQ (read only)** for `--m365-tools`. The field takes label names only: it refuses
  `unknown` (content without label information is never granted) and `off` (clearing the
  first box is how a peer gets none), saying why in the dialog's words rather than the
  CLI's, and the peer keeps the grant it had. **Change…** shows the peer's grant, and clearing
  the first box removes it; adding a peer again without ticking it keeps the one it had. A
  granted peer's row says **M365**, and its **Details** the grant ("M365: General, Public ·
  Work IQ tools"); see the [Security model](security-model.md).
- **Rename…** on a connected peer's card, or in **More…** on its allowlist row, sets the name
  this agent shows for that peer, its *shown-as name* (#1890): *Office 2* for
  `belton-devbox`, say.
  Only the owner can set it (like the rest of the web UI's API, `PUT
  /api/peers/{id}/shown-as` with `{"name"}` answers only your own session). It is kept in
  the profile under the peer's real name, each change is audited under that real name and
  said in the feed, and nothing changes on the peer: it isn't told. The Peers list, the
  allowlist, squads, the Plans view, the feed, task titles and **Move to…** show the
  shown-as name, with the real name in its tooltip and accessible description. A peer's card
  also shows the display name its owner set, if any (*owned by Ada Lovelace*).
  Plan text, `@peer` targets, squads' members, audit records and the CLI keep the real name.
  The plan editor and **Move to…** accept either name and save the real one. The name is one
  line of at most 64 characters. Rename… refuses, saying why under the field, a name that is
  already another peer's real or shown-as name or this agent's (whatever its case), `me`,
  `workiq`, or one that reads as a target (starting with `@` or `#`, or with a `:`). It also
  refuses one a step's `@name` could read as another name: one that starts with a peer's
  real name as a word (*office 2* next to a peer named `office`), or with another peer's
  shown-as name, or that another's starts with. So each name points to one peer. Clearing it
  (an empty name) shows the real name again everywhere.
- **Digital workers**: create [digital workers](accounts-and-profiles.md#digital-workers) that run on your
  sign-ins (sign in to Copilot right there with a GitHub CLI account), in the folders you
  pick; choose **Online**, **Pause** or **Offline** (when idle or now) with the same menu
  as peers, choose whether they start with this agent,
  change their role, providers, folders, MCP servers, Work IQ use, skills and memory with **Edit…**,
  set their **Models…** (your settings, or their own), read why one stopped on its own
  and when it starts again.
  - **The dialog** (**New worker** and **Edit…**) is one of the app's wide dialogs. Its title
    stays at the top and its error line, **Cancel** and **Save** stay at the bottom, always
    in view, while the form scrolls between them. A refusal shows in that error line, in the
    server's words, and keeps what you typed. Where the width allows, the short parts (name,
    role, sign-ins, Work IQ, starts with this agent) sit in two columns. **Edit…** of a worker
    with many folders and skills shows **Save** without scrolling.
  - **New worker** asks for a name, **Role** (what it's for, as in the Agent factory), the
    providers and the folders. **Role** is a text box of 2 or 3 lines that grows with its
    text, with a count; it holds at most 200 characters, all of them visible without
    scrolling sideways. Each folder is one line: its name, its most access and its
    path shortened (`~\…` under your home), with the full path in a tooltip. It also gives a
    worker, none by default:
    - **Uses your Work IQ sign-in (reads Microsoft 365)**, shown when you're signed in to
      Work IQ, else with the hint to sign in. Ticking a folder's Work IQ server (below) also
      ticks it.
    - **MCP servers** under each folder you tick: the servers that folder offers, each with
      its tools. Tick the servers, and the tools, the worker gets; it never gets more than
      the folder offers. Work IQ's server is offered for reading, and **It may also
      make changes in Microsoft 365** is a separate choice, shown where the folder offers it,
      that says each change still needs your sign-off.
    - **Skills it follows:** pick from your skills, as the factory's Configure tab does. The
      worker follows your skill by name, so it gets your changes to it. Each line has the
      skill's name and what it does, ticked ones first; **Filter skills** narrows them as you
      type, and the line beside it says how many are ticked, such as *2 of 38*. The list shows
      about 6 lines and scrolls inside.
    - **Memory** (the knowledge topics in every task, the lessons topic and the days lessons
      are kept) reads *Memory: none*, collapsed, when the worker has none, with **Set up
      memory**, which opens those fields.
    - **Run a factory agent:** only in **New worker**. It lists your agents with an active
      release and goes to that agent's Deploy (folders, canary, start), which makes a new
      worker ([what each gives](accounts-and-profiles.md#digital-workers)); an agent with no
      release says why.
  - **Edit…** opens the same dialog as "Edit NAME" with **Save**, filled in with what the
    worker has: role, providers, folders, Work IQ, MCP servers, skills, memory and **Starts
    with this agent**. **Edit…** has no **Run a factory agent**: deploying another worker
    isn't part of it. **Edit…** keeps what you leave unchanged and clears what you untick.
    In both dialogs the title, **Cancel** and **Save** or **Create worker** stay in view while
    the form scrolls.
    The lessons topic is also one of the topics to tick: the worker gets its lessons with its
    tasks only when it is ticked.
    The name can't change. The worker keeps its key, squads and allowlist entries. Taking a
    folder off stops the worker sharing it. When a running worker reads a change only when it
    starts, its row says so and offers to restart it. A refused change (a provider you aren't
    signed in to, a folder you don't share, a role too long, Work IQ without your sign-in, a
    folder that doesn't offer an MCP server or tool, a skill you don't have, a topic you
    don't have) shows beside its field, in the server's words, and keeps what you typed. For a
    worker that runs a factory agent's release, the role, providers, models, folders, MCP
    servers, skills and memory are read-only, with "Set by release X of factory agent Y: change
    them there" and **Open agent**, and its row has no **Models…**. The feed and the worker's
    audit log record each change. (API: `PATCH /api/workers/{name}`, see
    [digital workers](accounts-and-profiles.md#digital-workers).)
  - **The row's details line** names what the worker has, each part only when set, such as
    "Work IQ · MCP: workiq (desk) · skills: code-review · memory: glossary (+lessons) · models:
    its own · squads: #a, #b", each with a tooltip. A skill you deleted or made private
    since shows as *(deleted or private)*, and the worker runs without it. A server, tool or
    Work IQ changes the worker still has but your folder has stopped offering show as
    *not offered now*, such as "MCP: tickets (desk: close not offered now)", and the worker's
    tasks go without them.
  - **Its folders follow yours.** Each worker that has a folder of yours follows your changes to
    it, at no more access than yours: its checks and task limit (**Settings › Shared folders
    and checks**), its MCP servers (**Tools**), unlinking its repository, and what you change
    with [`proofkin share`](commands.md). An MCP server or tool the folder no longer
    offers goes from the worker's copy, and one you pause is paused there until you resume it.
    One you add isn't added to it, and raising your access doesn't raise a worker's. The feed
    names the workers changed. A running worker applies it within seconds, and one that isn't
    running has it when it next starts. As a worker starts, a copy that still has more access
    than your share drops to yours, and the feed says so.
  - **A folder only the worker shares** (one you don't share) is one block, on the worker's
    row and in **Edit…**. It is a status, not a checkbox: "Only tester shares desk", with its
    path shortened as your folders' are and the whole path in its tooltip. A sentence says
    what it means: "It isn't one of your shared folders: tester can still use the files here,
    with its own access, and changes to your folders don't reach it." If you share another
    folder by that name, it says so instead. **Edit…** also lists its MCP servers there as text,
    not as checkboxes, such as "files (read, list)", or "workiq: not offered (you don't share
    desk)" for one your folder gave it, which its tasks go without. If only some of its tools,
    or its changes, aren't offered, it names those: "workiq (ask; fetch not offered now)".
    **Save** keeps the folder and its servers as they are.
    Two actions:
    - **Take it off** removes the share and leaves the files. It takes effect at once,
      without **Save**, from the row and from **Edit…**.
    - **Share it as yours…** opens the form that shares a folder, on **Get started**, with
      the name and path filled in; nothing is shared until you choose **Share folder** there.
      Once you share it, the worker follows your share, as with any of your folders, and the
      warning goes away.

    (A worker made before this, or given a folder from a terminal with `--profile`, can have
    one.)
  - **More…** has **Chat with it**, **Give it a task** (**Run task**, set to run on it),
    **Open its log**, **Show its data folder's path** (with **Copy path**), **Open its audit
    log** and **Delete…** (once you type its name; it leaves your allowlist and squads).
  - **The API** (`POST /api/workers` and `PATCH /api/workers/{name}`) takes `workiq`
    (`true` or `false`), `mcp` (a list of `{"folder", "server", "tools", "changes"}`)
    and `skills` (a list of names). On edit, a field left out is kept and an empty list
    clears it. A refusal names the field: a folder that doesn't offer the server or tool,
    Work IQ not signed in, no such skill, or a folder's Work IQ server without `workiq`,
    which names both.
- **Your ticket** with a copy button, plus this agent's profile, network, providers, accounts,
  **Work from peers** with **Pause** and **Resume** for this agent,
  its [models](accounts-and-profiles.md#models) with **Models…** to choose the ones peers may pick,
  access level and workspace, and its shared folders, each with a **Team plan…** button (for
  folders with edit or full access) to set or remove the folder's
  [team plan](plans.md#team-steps-handing-work-down-a-level), or have its model write one for each
  team step, approved by you first if you like.
- **GitHub**: **Sign in to GitHub** with a GitHub CLI account; once signed in, the card shows it
  as the **default account for new repositories** on its host (a repository connected to no
  account is reached with it too; each repository's own account is under **Repository
  accounts**, see [Trackers mapped to repositories](lifecycle.md#trackers-mapped-to-repositories)), and
  **Change account** next to it switches to another one (the account in use is
  preselected), or **Sign in another account** with a code entered on GitHub. The card
  says what each scope of the account's token is for, with **Grant access** when the
  tracker's board needs the `project` scope, and names the GitHub CLI's active account
  when it is another one. Task branches show the issues their pull request closes, and
  **Open PR** fills in `Closes #N` for them. Each branch says where its work is and
  whether deleting it loses anything: "merged in #7", "its commit is on main" or "its
  changes are on main" (merged another way, e.g. squashed) read **safe to delete**;
  otherwise it says what isn't on the repository's branch yet ("its issues are closed ·
  not on main: 1 commit, 9 files (+213 −100)"). **Review changes** shows its commits, the
  proof a pull request would carry, its files and its diff, with **Delete branch…** and
  **Open pull request…**. The card offers only **Delete branch** once nothing would be
  lost, **Review changes** and **Delete branch** once its pull request or its issues are
  closed, and **Open PR** only while there is work to merge (see
  [task branches](lifecycle.md#when-a-task-branch-is-done-with)). The card opens at once with
  the GitHub CLI's accounts and the task branches as they were last read (for up to 30
  seconds), and reads them again in the background: it shows **Reading the task branches…**
  until the first read ends, and loads again by itself when what it reads changes. A sign-in,
  a grant and **Delete branch** read them again at once. `GET /api/github` says when they were
  last read (`state_at_ms`) and whether a read runs now (`state_refreshing`) (#3180).
- **Work IQ**: the [Work IQ](work-iq.md) account this agent uses for Microsoft 365 work
  context and how it connects ("ada@contoso.com through the Work IQ CLI"), and today's calls
  against its [budgets](commands.md#work-iq-audit-file-and-budgets) ("Today: 3 of 200 Work IQ calls (at
  most 25 per run)"). It also says where [sign-off notices](commands.md#sign-off-notices-in-teams-or-mail)
  go ("Sign-off notices: by mail to ada@contoso.com"), or, while they are off, the command
  that turns them on; a digital worker that uses its owner's account shows its owner's
  setting. **Sign in…** signs in through the Work IQ CLI, as
  `auth login workiq --cli` does: an account the CLI has signed in (empty: its default
  account) and, when the CLI isn't found, where it is; if the sign-in fails, the dialog says
  why and keeps what you typed. Your organization's own app (the hosted connection) signs in
  from a terminal instead: the dialog shows the command to copy. **Check** runs the
  [doctor](commands.md#checking-the-work-iq-connection) and lists each check (passed, failed or
  skipped) with its detail and, for the one that failed, the fix and who makes it (you, an
  admin or support); its last check is one real call, counted against the budget.
  **Check a channel…** finds out whether Proofkin can post in one
  [Teams channel you choose](work-iq.md#checking-a-teams-channel): it shows the message first,
  and posts it, once, only when you press **Post in the channel**.
  **Budget…** sets the calls a day and per run, and **Sign out** asks first (the budgets and
  the audit file stay). A digital worker that uses its owner's account shows "Uses alice's
  account: …" with only **Check**; one its owner hasn't allowed to says how the owner turns
  that on. (API: `GET` and `DELETE /api/workiq`, `POST /api/workiq/sign-in` with
  `{"account", "cli_path"}`, `POST /api/workiq/doctor`, `PUT /api/workiq/budget` with
  `{"per_day", "per_run"}`, and, for **Check a channel…**, `POST /api/workiq/channel-check` and
  `POST /api/workiq/channel-check/post`.)
- **Ask code owners for approval**, at `#settings/merging/approval-messages`: for each
  repository, whether a Teams channel gets [messages to code owners](work-iq.md#messages-to-code-owners),
  which channel, whether they also go by mail to who can approve, where each value comes from, and
  the last messages, with when one was last sent or why it can't be. **Ask for approval…** over the rows
  [asks for open pull requests you name](work-iq.md#ask-for-approval-of-any-open-pull-request),
  once you saw the message. A pull request step's card in Tasks says
  [what became of its message](pull-request-steps.md#the-steps-card), and has **Ask for
  approval…** in its **More…** menu. (API: `/api/approval-messages`.)
- **Tracker**: link the repository (and project board) your plan runs are tracked on, by
  default for the repositories on its host that have no tracker of their own (**Repository
  trackers**, beside it, maps a repository to another; see
  [Trackers mapped to repositories](lifecycle.md#trackers-mapped-to-repositories)), see
  the board's statuses or why it isn't updated (a missing scope with **Grant access**, and
  the commands to run in a terminal instead; anything else with the command that fixes
  it, to copy),
  **Board items** (what is open, by status, with labels, **Plan it**, **Draft with a model…**
  and **Suggest next**; see [docs/board-items.md](board-items.md)) and
  **Add existing issues**
  (the open issues not on the board, issues by number or everything, counted first, then
  added in the agent with its progress and result on the card; see
  [tracked work](lifecycle.md#tracked-work)). A tracked plan's card
  links its issue, and each step its sub-issue (see
  [tracked work](lifecycle.md#tracked-work)). It takes an Azure DevOps project too, as
  `ado:organization/project` (#1891): its runs get work items in the project's Azure Boards, of
  the type you give (empty: the process's backlog type), with a Task per step, made with the
  account of a repository you connected in that project, which needs Work Items (Read & write)
  there ([Azure Boards](azure-devops.md#azure-boards)). The card shows the type and that
  account, or why it can't reach them; a run tracked there links its work item, and each step
  its Task, wherever a run on GitHub links its issues.
- **Task cards** show up to four lines of the task; **Show all** / **Show less** expands a
  longer one. A result scrolls in its card; **Open** shows all of it in a large view, to
  copy or download as Markdown. A running step's line under its progress counts its model's
  tool calls, edits and checks, and quotes, on its own line, what the model last said (its
  first line, cut at a word). A pull request step that waits for GitHub, the merge, a person
  or a sign-off names the wait, shows when it began, and folds its **Last maintenance
  round**; plan cards count it as waiting, as they do for an availability step while its
  peer finishes its work. Every status chip is one of a closed set, each with one word, one
  icon and one color: **Failed**, **Timed out**, **Lost contact**, **Needs you**,
  **Cancelling…**, **Paused**, **Running**, **Waiting**, **Resumed**, **Cancelled**,
  **Skipped** and **Done** (see [UX design guidelines](ux-guidelines.md#components)).
  What a waiting step waits for (GitHub, a free slot, a person) is in words beside its chip.
- **Chat**: **All Peers** is public to you and your currently connected, allowlisted peers,
  not to the internet. This conversation is the activity feed, which also shows joins,
  leaves, refused connections (with **Allowlist…** for a teammate who allowlisted you first),
  and tasks peers delegate to you. Notices are rows with their time; a long one shows its
  start, with **Show more**. GitHub issues and pull requests a notice names link to GitHub
  in short (*acme/app#712*), evidence runs open in the page, and commits show their first
  10 characters. **All**, **Messages** and **Activity** above the feed choose what it shows
  (remembered in the browser). **New private chat** sends only to the peers you tick.
  Choose one peer (your boss, a worker, or another teammate) or several for a group.
  **Select All** ticks the peers currently connected that support
  private chat; it does not switch to All Peers or add peers that connect later. The composer
  shows exactly who can see the message before you send it, in its audience line (in the
  **?** popover, and as the one short muted line under the card when it says something new). To reply, pick the private
  conversation; a reply goes to the same members, not everyone online now.

  **Conversations**, beside the feed, lists every **Ask an agent** conversation and private
  chat, pinned ones first, then the latest active, kept in your profile as lead sessions are:
  open one to read all of it and go on, after a reload or a restart too. **New conversation**
  starts another. From the list you can rename, pin, search, archive and delete them (see
  [Chat conversations](#chat-conversations)).

  Messages, yours and peers', public and private, show as Markdown (bold, *italics*, code,
  links, lists, tables, code blocks; the line breaks you typed stay; HTML in
  a message stays text). A peer's message shows as text from outside: each link shows the
  host it goes to after its text, and each hidden character shows as a marker such as
  `⟨U+200B⟩`. In
  a message, **@name** of a peer this page knows (an allowlisted name, a connected peer's
  name or your agent's) shows as a chip with the name, tinted in that peer's avatar color;
  other @names stay text. **#N** links to issue N of the linked tracker's repository on
  GitHub when a tracker is linked. Mentions only change how a message looks: it still goes
  to the same people, whoever it mentions. The composer's **Preview** shows chips and
  links as the feed will.

  As you type, **@** suggests the peers (online first, digital workers marked) and your
  agent. In a question to your own agent it can also find
  [people in your organization](work-iq.md#people-in-the-directory-from-chat).
  **#** suggests the squads and the issues of the plans in Tasks, from the same
  list as the plan editor's: Up and Down choose, Enter, Tab or a click types the choice in
  (Enter doesn't send while the list is open), Esc closes it.

  Use the web UI (`--ui`) on each participant's agent. Private messages go directly to each
  recipient, not through the boss. To reply to a group, all its other members must be
  connected to you, on your allowlist, and able to use private chat. A missing or older
  recipient blocks the send rather than changing the audience. A queued send is not a
  delivery receipt. Private messages are text only (up to 8,000 UTF-8 bytes and 64 recipients);
  only the local UI owner can read them. Each private chat is kept as a
  [conversation](#chat-conversations) in that agent's profile, so it comes back after a
  restart. They never enter the activity feed, a model, or Proofkin's task history or logs.
  Removing a peer in the web UI or with `proofkin peers remove` stops sending and receiving
  chat with that peer without restarting, but does not erase copies it already received.
  The removed peer also stops being offered to answer questions and stops being asked for
  context at once.

  **The composer** ([#3742](https://github.com/mcbelton/proofkin/issues/3742)) gives the
  conversation the room, and the text box is the main thing in it. Above the box is one
  toolbar row: the mode tabs (**Chat**, **Run task**, **Plan**, **Lead**) at the left, then
  the choices for the mode as compact selects. For Chat that is the conversation kind
  (**All Peers**, **New private chat**, **Ask an agent**), and for Ask an agent **Responder**,
  **Model** and **Reasoning** follow it in the same row. There is no fieldset legend: each
  select has an accessible name (an `aria-label` or a visually hidden label), and the row wraps
  to a second row only when the width runs out (at 390 px, to two rows at most). Tab goes
  mode tabs, toolbar selects, text box, the card's footer, **Send**.

  The box is one bordered card. Its text box is 1 row when empty, grows with its text up to
  about 40% of the main pane, then scrolls inside itself, and shrinks back after you send.
  In Chat, the footer holds **Edit | Preview**, **?** and **Send** at the right, even at
  390 px. **Ask an agent** adds **+** (attach) and, for model responders, **Look up context**.
  Images and documents you paste, drop or attach show as chips inside the
  card. Enter sends and Shift+Enter adds a line, as before. The hints that used to sit in rows of
  their own are out of the way: the Enter and Shift+Enter keys, the Markdown help (with
  `@` and `#`), what you can paste or drop, and the follow-up note are in the placeholder, a
  tooltip or the **?** popover, which also holds the audience line and the lookup's
  explanation. Under the card at most one short muted line says who will see the message
  ("Public: you and all connected…") or, once a question is typed, what the lookup preview
  sends; it shows only when it says something new. Chat and lookup errors appear below
  the card, Lead errors above it, each whole, with its buttons. Screen readers announce each
  error.

  **The default split favors the conversation.** With nothing dragged, the composer takes what
  it needs (about 120 to 160 px for Chat with one line typed; at most 200 px empty at
  1396×768 and at 1440×900, so the feed has at least 60% of the main pane) and no more than
  40% of the main pane. It may take up to 56% while it shows an error, and up to 72% in **Plan**,
  for the plan's check under its box, and while the form that attaches a topic, a link or a
  Microsoft 365 file is open. A height you drag it to stays (kept in this browser as the layout's
  composer height); double-click the splitter above the composer, or press Enter on it, to
  reset to the default.

  **Run task, Plan and Lead use the same frame.** **Run task**'s Provider, Run on, Model,
  Reasoning and folder choices are in the toolbar row, the same way. **Plan** keeps its
  taller box (6 rows) and its plan hint (colored as you type, **Ctrl+Space** and the rest)
  is behind **?**. **Lead** shows why it can't send and its usage together in muted text, which
  wraps when it is long.

  Choose **Ask an agent** to ask a question without sending a chat message to peers.
  To ask a model, pick a **Responder** (this agent or a peer that lets you run tasks in its `data`
  folder). **Model** and **Reasoning** start at that responder's defaults and list the
  other choices it allows and its model supports. If a model or reasoning level you selected
  is withdrawn after you ask, the question fails rather than substituting another choice.
  Update peers before choosing them as chat responders. Only the typed question goes
  to the chosen model provider, in an empty workspace without peer memory or built-in tools;
  a follow-up to a peer's agent also carries the turns that agent answered in the conversation
  (see [Chat conversations](#chat-conversations)).
  A Copilot question's model gets its own short instructions instead of the CLI's: it is
  told it has no tools unless it can use Work IQ, and is told nothing about the responder's machine.
  Its reply shows in the conversation and is kept there and under **Tasks**, never in the
  activity feed. While it runs, one status line shows what the turn is doing, without queries
  or results ([Asking Microsoft 365 in chat](work-iq.md#asking-microsoft-365-in-chat)). For a failed question, the
  responder's audit log records a fixed reason, not the provider's error text.
  Codex questions use the profile's sign-in but load nothing from its Codex `config.toml`.
  A model provider configured there, such as Azure OpenAI, does not apply to questions.

  A digital worker you've enabled for Work IQ is marked **uses Microsoft 365 (Work IQ)** for
  Copilot and Claude when its gateway is on. For your questions it can use the read-only Work IQ
  tools, without a folder's `workiq` server. Calls are audited as `chat-ask`; no changes are
  offered and no sign-offs are requested, and its answer offers no next steps (those come
  only under answers from this agent, Microsoft 365 Copilot or a Work IQ agent). Other peers
  and Codex questions get no Work IQ tools.

  To ask Microsoft 365, sign in to [Work IQ](work-iq.md#microsoft-365-work-context-work-iq), then pick
  **Microsoft 365 Copilot (Work IQ)** or one of your organization's named agents in
  **Responder**. Your question appears in the conversation at once and the box clears.
  Under it, **Asking Microsoft 365 Copilot…** shows how long it has waited, then each step
  Work IQ reports (such as "Searching your mail") and any partial answer as it arrives.
  The task's progress also counts the answer's tool calls as they run, by kind (mail,
  calendar, Teams, Microsoft 365, other tools): how many wait, run, finished or failed,
  never what they asked ([tool progress](work-iq.md#3-content-policy)).
  When the responder reports its tool calls, as a peer's agent or Microsoft 365 can, that
  line becomes one status that changes in place, such as **Checking mail and calendar · 2
  running · 3 complete · 18s**. It names mail, calendar or Teams only when every call is
  known to be one of them, and otherwise says **Checking Microsoft 365** or **Running a
  tool**. It shows queued calls apart from running ones only when the responder reports
  them, says when a call is retried or failed, and never shows a total that isn't known.
  Responders that report no tool calls show their step as before. **Stop** clears it and
  the line says **Stopping…**; the line is gone once the turn ends.
  The ask is a running task in **Tasks** from the moment you send it, and a page reload
  brings the running turn back. **Stop** on the pending turn cancels it: the turn says it
  was stopped and the conversation keeps its earlier turns. An answer may take up to three
  minutes and the question is never sent twice; past that the turn says Microsoft 365 took
  too long and offers **Try again**. The answer and its citations then replace the status
  and are kept in the conversation and in **Tasks**. A follow-up in the same conversation
  gives Work IQ that responder's latest turns there as context: at most 6, within 16,000
  characters, after a reload or a restart too, while you can read all of it.
  **New conversation** asks without earlier turns, and the conversation you leave stays in
  the list. Choosing another responder goes on in the same conversation: a Work IQ responder
  or a peer's agent gets only the turns it answered there, and this agent's model only your
  question.
  Microsoft 365 questions use your own sign-in and go only to Work IQ for their answer, not
  to a peer, the shared-notes lookup or the activity feed. If you ask from a digital
  worker that you allowed to use Work IQ, it uses your account, not the worker's.

  Under an answer from this agent's model, Microsoft 365 Copilot or a Work IQ agent,
  **Next steps in Microsoft 365** may offer up to 6 cards: a reply in Teams or by mail, an
  answer to a meeting invitation, an event or a reminder the answer points to. This agent's
  model proposes them from your question and the answer; each is a draft you can edit, and
  nothing changes until you press its button (**Send**, **Accept**, …), which makes exactly
  the change the card shows, once. A reply card's draft reads the conversation first (the
  Teams thread before and after the message, or the mail's conversation), with a **Context**
  choice and a line saying what it used. A reminder's card can **Make it a meeting**, and a
  meeting's **Make it a reminder**, until you sign it off. See
  [Next steps from an answer](work-iq.md#next-steps-from-an-answer).

  **@ finds people in your organization.** On a managed machine, with Work IQ signed in
  and Microsoft 365 changes on, type a name after `@` in a question to your own agent (this
  agent's model, Microsoft 365 Copilot or a Work IQ agent). The local page lists matches
  apart from peers and agents, each with name, job title and address. Picking one inserts a
  chip that keeps the address in the question, as `Ana Ruiz <ana@contoso.com>`, so Next steps
  may invite that person to a meeting. A person never routes the question: `@` for peers and
  agents works as before, and when the question goes to a peer, `@` suggests peers and agents
  only. A meeting card's attendee field suggests people the same way as you edit it.

  Choosing a peer as responder or mentioning one with `@` stops directory suggestions.
  If your question still contains a picked address, the composer holds the send and names the
  peer. You can remove the picked addresses (keeping the names) and ask that peer, or ask
  your own agent with the addresses. The composer never changes your text by itself.
  Proofkin doesn't save the [directory search](work-iq.md#people-in-the-directory-from-chat)
  or its results. The question you send and a meeting draft you save keep the text you chose.

  The answer can also propose steps through your other tools
  ([#1746](https://github.com/mcbelton/proofkin/issues/1746)), and the heading then says
  **Next steps**. Each is a card of its own, within the same 6, and, as those in Microsoft
  365, they are proposed only while Work IQ is signed in:
  - **Comment** on a pull request, or **Post the review** of it, on GitHub with the account
    gh is signed in with, or on Azure DevOps with the account its repository is connected
    with. The card shows the repository, the number, the host and the whole text.
  - **Start the plan**: this agent's model drafts a plan for the item, as the Develop lead
    does, and the card shows its text (*Drafting the plan* meanwhile). It starts only when
    you sign off that text, once.
  - **Run** a task on one of your digital workers: the card shows the worker, its folder and
    the task. Its result comes back to the card, and the Microsoft 365 changes it points to
    become cards of their own, each signed off on its own.
  - **Call** a tool that changes things, of an MCP server one of your folders offers: the
    card shows the folder, the server, the tool and its arguments (edited as a JSON object).

  How these cards work:
  - **Only what your tools can make.** As it proposes, the model is told the tools you have
    now: Work IQ's change tools when Microsoft 365 changes are on; each tool of your folders'
    MCP servers, with what its `readOnlyHint` and `destructiveHint` say (a hint the server
    doesn't give takes the MCP specification's default: it changes things and may destroy
    them); the GitHub account gh is signed in with and the Azure DevOps accounts your
    repositories are connected with, by name, never a token; and Proofkin's own actions
    (drafting and starting a plan, a task on a digital worker). The agent checks each
    proposal against that list, not only the prompt: a step of any other kind gets no card.
    One a tool of yours can't make now still shows, and its card says what's missing and how
    to fix it (gh isn't signed in, no Azure DevOps account is connected to the repository,
    no such worker or it isn't running, no folder offers that server or tool now), its
    button off, with **Copy draft**.
  - **Never from quoted words.** As with Microsoft 365's cards, a step comes from your
    question or the answer's own words, never from what the answer quotes (a mail, a
    message, a tool's result). A pull request, or the issue a plan is for, is one those
    words name by its number.
  - **Signed off exactly as it will be made.** **Edit** changes the words, the plan or the
    arguments; the button signs off what the card shows by its SHA-256, as Microsoft 365's
    cards do, so an edit needs a new sign-off.
  - **Made once, its outcome shown.** Not a second click, a reload or a restart makes it
    again. The card then says how it ended: *Done* (with the comment's link), *Failed* with
    why, or *Outcome unknown*, also when the agent stopped while making it.
  - **Audited without its text.** Each one made is a line in `audit.jsonl` with its kind,
    what made it, what it acted on by name and how it ended, never its words, arguments or
    result: `Chat action 0123456789abcdef (pull_request_comment) in conversation
    fedcba9876543210: github acme/app#12, done`.
  - **Nothing approves or merges a pull request.** A review comments or requests changes,
    never a vote: on Azure DevOps, and on GitHub on your own pull request, where changes
    can't be requested, it is a comment that starts with **Changes requested.**, as its card
    shows. A step that would approve or merge gets no card, whatever the model proposes: a
    review that approves, a comment with a line that tells a bot to (`/approve`, `/lgtm`,
    `/merge`, `bors r+`, `@dependabot merge`, `@mergifyio queue`), or an MCP tool whose name
    or arguments would (`merge_pull_request`, `"event": "APPROVE"`, `"autoComplete": true`),
    even one its server says destroys nothing. The button checks again before it makes
    anything.
  - **A destructive tool is never offered.** An MCP tool that may destroy things isn't in
    the model's list and gets no card, whatever the model proposes. Before a call the
    server is asked again, and a tool it now marks destructive isn't called.
  - **A read-only tool runs only on your click.** Its card's **Read** runs it once, with
    the arguments shown. What it answers comes back to the card as external content, with
    its source: data, from which no step is made.

  For model responders, **Look up context** (the toggle chip in the card's footer; its
  tooltip and accessible name say **Look up context in peers' shared notes**) is on by default.
  A question quoting Microsoft 365 content or containing picked addresses skips the preview
  and lookup, even when on.
  After you pause typing for 400 ms, the composer previews the words it hashes and the
  peers it would ask, in the muted line under the card. Your words come first, then quoted
  lines if there's room. Link text counts, but URLs don't. The responder, model and reasoning
  choices stay in place as you type.
  The last preview for the responder stays visible, marked **Updating…**, and the button
  says **Checking…** while the new preview loads. With lookup on, you can send only after
  the preview matches your question. A change to which connected peers can receive the lookup
  refreshes the preview; a change in peer load doesn't.
  Eligible sources get unsalted SHA-256 hashes of up to 16 topic words, not the full
  question or any chat history. A peer can guess common words by hashing a word list.
  Turn the chip off to ask without the lookup; no peer gets a context query.

  To make notes searchable, put UTF-8 `.txt` or `.md` files directly in a `chat-context`
  folder at the root of a share (including `data`). Publish only notes suitable for that
  share's audience. Proofkin skips linked files, Work IQ marked files, and files with
  recognized secrets.

  The source requires a folder grant for you and for any peer you chose to answer.
  Being the boss or owning a worker gives no automatic grant. The source checks the
  live and saved grants and shares again before sending. At most four matching lines are
  shown, each labeled with its peer, share, relative filename and line. If none can be
  released, including when a source is offline or access was revoked, you see
  **Context is unavailable**. The
  excerpts are only in the current Ask response: never in chat or task history,
  notifications, caches, logs, or model input. A revocation does not recall copies
  already released to an authorized requester. All Peers and private messages do not
  search shares.
- **Run task**: in the toolbar, pick a provider and where to run it (*This agent*, a named peer, *Any peer*
  when several serve it, or a squad: its least busy member that can run it, moving to another
  member if that one turns it down; the built-in **#any** is every peer on your allowlist), and the peer's folder. **Model** and **Reasoning** list
  what that peer lets you pick (its defaults selected; see [Models](accounts-and-profiles.md#models)).
  Open **Tools and checks** in the footer when the folder offers them. For MCP servers, tick
  the ones the task may use (each shows what its owner says it is for). Where you have
  full access to the folder, tick the checks its runtime runs after the model
  (**Verify with**, and how many attempts it gets while they fail): the task is proven
  only if they pass, and it is kept under **Evidence runs**. The **+** below the text box,
  a paste or a drop sends [images, documents, knowledge topics and links](#attachments-in-a-message)
  with the task, to the peer that runs it only.
  The **Tasks** panel shows status and elapsed time, what the peer is doing right now
  ([live status](plans.md#live-status)), renders results as Markdown, inert, as text from outside (a
  peer wrote them, [#2624](https://github.com/mcbelton/proofkin/issues/2624)): an image from
  anywhere but this agent never loads and shows as "image blocked: *host*", each link shows
  the host it goes to after its text, and each zero-width, invisible or text direction
  character shows as a marker such as `⟨U+200B⟩`, counted above the text. So do a peer's
  answers in Chat, the steps a team step's lead reports, a pull request step's last
  maintenance round, an evidence run's report and what a peer asks you to approve. It can copy
  results and errors, has a **Cancel** button on running tasks, and links each plan step,
  and each task kept as evidence, to its **Evidence run**. A plan is one card with a bar of
  its steps, its steps in the order they can run, **View graph** (its steps as a
  [graph](plans.md#the-plan-graph), live), **Cancel plan** and **Evidence run**, and
  **Resume…** once its run stopped (see [Resume…](#web-ui-resume) below); a
  [team step](plans.md#team-steps-handing-work-down-a-level) shows its lead's team steps under it,
  live. On the card, a line joins each step to each step that waits for it: solid from a step
  that passed, thick and dashed from one that is running, dotted from one that hasn't started
  or didn't pass. Point at a step, or move the focus to it, to bring out its own lines. A step
  with no line waits for no other. The steps stay in one row: a wide plan scrolls sideways in its
  card, whose edge fades where there is more. The card scrolls to the running step when you first
  see it and when another step starts, and otherwise stays where you scroll it. A card of 480 px
  or less, as on a phone or in the **Tasks** panel at its first width, has no lines: it lists the
  steps from top to bottom in the order they run, each with the steps it waits for, such as "after
  rule and docs". Widen or maximize the panel to see the lines. Tab goes through the steps and
  their buttons in the same order in both forms, each step scrolled wholly into view, and a screen
  reader hears the same words. The
  lines run from the right side of a chip to the left side of the next, and their states differ
  by more than colour; the colours follow the light and dark themes and the system's high-contrast
  colours. Nothing in the lines is animated. The page itself never scrolls sideways.
  **Plans**, in the panel's head, shows every plan as one graph, with how they wait for
  each other ([the Plans view](plans.md#the-plans-view)). The latest 200 tasks are kept
  in the profile (`tasks.json`, long results cut at 32,000 characters) and come back
  after a restart; one the agent stopped in the middle comes back cancelled, saying so,
  but a plan's steps come back running: the plan goes on (see
  [squads and plans](plans.md#squads-and-plans)). The feed says how many it cancelled and where
  each goes on: a chat question with **Ask again**, a plan step with its plan's
  **Resume…**.
  A question asked in **Chat** that failed or was cancelled (by you, or by the agent
  stopping) has **Ask again** on its card in **Tasks**: it asks the same responder the same
  question, with the same provider, model and reasoning effort (`POST /api/chat/ask` with
  `"repeats": <its task ID>`), without looking up context in peers' notes. The new task's
  card links back to the question it asks again, and the old card says **Asked again (#N)**
  and offers it no more. A question sent with images says to ask it again from **Chat**,
  since its images aren't sent again from Tasks. For a question carrying a Microsoft 365
  quote, quote the answer again in **Chat** so the agent can check it again. Plan steps,
  running tasks and answered questions have no **Ask again**: a plan's steps go on with
  **Resume…**.
  **Clear finished** lets the done and cancelled ones go, with their skipped steps (running
  ones stay). Those that failed, timed out or lost contact stay alike until you clear them: a
  task that ended so, and a plan whose newest run has such a step (see below), so you can
  look at them first, or while the boss waits to resume them. Each task in the agent's answers carries its
  status (`state`, such as `failed`, `timed_out` or `lost_contact`) and, where **Clear
  finished** keeps it, `"clear_keeps": true`, so the page keeps the same ones the agent does.
  The head's count and **Select failed** cover only the ones whose status is **Failed**, as
  their cards say: those that timed out or lost contact are kept all the same, but not
  counted or selected as failed.
  The button stays in the **Tasks** head; while nothing that didn't fail can
  go it is aria-disabled (it keeps the focus, and pressing it does nothing) and says why
  ("Nothing finished to clear: plans that run, wait or are being resumed stay", as its
  tooltip and to screen readers). It clears at once, with no question: an **Undo** under the
  **Tasks** head ("Cleared 3 finished tasks; failed, timed-out and lost-contact ones stay:
  Undo brings it back for 10 minutes.") brings them back, where they were, for 10 minutes.
  While plans or tasks whose status is **Failed** can be cleared, the head says how many ("2
  failed, kept until you clear them") and offers **Select failed**, which ticks them and
  shows the bar below. A plan that failed while a run resuming it goes on has no box: once
  you select something, the bar says "Plan N is resumed in plan M: clear it with that run".
  To clear only some, failed ones
  included, tick
  the box on each finished plan or task card (done, failed or cancelled; running and waiting
  ones have none): a bar then offers **Select failed**, **Select all finished** and **Clear
  selected (N)**, which runs at once, offering an inline **Undo** for ten minutes in place of
  a question. While a clear is sent, its button says "Clearing…" and does nothing more if
  pressed again. A plan goes with its
  steps, and evidence runs stay either way. The boxes are labeled for screen readers, the
  bar's buttons are reached with Tab, and once nothing is selected focus goes back to the
  **Tasks** heading. The page clears them with `DELETE /api/tasks` and a body such as
  `{"plans": [7], "tasks": [3, 5]}`: only those go, failed or not, and it refuses the whole
  list, clearing nothing, if one of them hasn't finished (409), isn't in the list (404) or is
  a plan's step (400: clear its plan). Without a body it clears every finished one but those
  that failed, timed out or lost contact, as **Clear finished** does. Its answer's `undo` (`{"cleared": ID, "undo_ms":
  600000}`, or null when nothing was cleared) names what `POST /api/tasks/restore` with
  `{"cleared": ID}` brings back; after 10 minutes that is refused (404). The plans and tasks
  go back once, and their images stay until that window ends. The window is kept in memory,
  so restarting the agent ends it early, and then they are gone.
  A plan and the runs that resume it go together: they show as one card (see
  [Resume…](#web-ui-resume)) with one box, on the outer card, offered once the newest run
  has finished, and both **Clear finished** and **Clear selected** clear the whole family
  (the agent keeps a plan while a run resuming it goes on). **Clear finished** keeps a family
  whose newest run has a step that failed, timed out or lost contact, and clears one whose newest run is done or cancelled whole, its
  earlier failed runs with it. While a running plan builds on a family's run
  (`base=RUN:STEP`), **Clear finished** keeps that family. When the list grows past 500 tasks (200 kept across restarts),
  the oldest done and cancelled plans and tasks go first; failed ones go, oldest first, only
  when that isn't enough.
  Each plan's card is titled with its plan ID (*Plan 7 · started 10:42*, or *added 10:42*
  while none of its steps has started), the number its evidence run keeps (`plan` in
  `run.json`, shown by `proofkin runs list` and `runs show`).
  A plan ID is never given to another plan or task, even after **Clear finished** and a
  restart. Starting a resume names both plans: *Resuming run 1716… (plan 7) in plan 9*.
  The pane's find bar, above its sections, shows only the cards that match words, numbers
  and qualifiers such as `is:failed`, `peer:`, `plan:` or `since:2d`, says how many match in
  each section with a link to it, and is kept in the address (`#tasks?q=…`) and the browser's
  storage: see [Finding in the Tasks pane](tasks-find.md).
  The **Needs you** strip, pinned at the top of the pane above everything else, lists what
  waits on you in one place, headed *2 need you*: approvals waiting for you, merge holds and
  merges left to you, held releases, pull request steps that need a person, plans whose start
  is blocked or waits on stuck work, lessons pull requests whose repair waits for you to
  pick a worker (#3995), and Inbox requests waiting for an answer, a sign-off or a draft's
  grade. Each row says what, where, why and since when, and its link goes to the step,
  waiting plan, approval, release card, request, or the lessons pull request's row in
  Settings. Sign-offs and merges come
  first, then questions, then grading, oldest first; past five, the rest fold under *N more*.
  It can't be dismissed: a row goes once it is resolved, and the strip with the last one.
  What failed, timed out or lost contact isn't in it. A lessons pull request's button goes to its
  row in Settings, whose **Address now…** runs one round on a worker you pick
  ([when the strip lists one](skills.md#needs-you)). The strip's status line
  (`role="status"`) says what entered or left it, such as *Needs you now: …* and *No longer
  needs you: …* (#3142). After a reload it stays silent until tasks, approvals and the Inbox
  have all been read (or the Inbox is known to be unavailable), so the items already waiting
  aren't read out; from then on it says only what enters or leaves. One announcement names
  at most 3 items, then counts the rest (*Needs you now: A; B; C; and 7 more.*), and the same
  goes for *No longer needs you*. The status line is announced while the tasks pane is
  collapsed too, and the collapsed pane's head shows how many items need you.
  **Releases** shows each enabled repository's current stage, how long it has been there,
  the version once chosen and any reason for a hold. The stage clock starts when the
  stage begins, even if the hold comes later. **Bump plan** opens the plan in Tasks or
  its evidence run if the plan has left Tasks.
  **Evidence runs** and the **Audit log** are searched on the server: their filter chips and
  the find bar ask `GET /api/runs` and `GET /api/audit`, each holds the newest page with a
  count of how many match (*20 of 57*), and **Load older** pages back to the first (see
  [Searching evidence runs and the audit log](runs-and-audit-search.md#in-the-web-ui)).
  **Tasks** lists its plans and tasks in eight groups, in this order, each saying what its
  work is doing (#4602):
  1. **Needs you**: what waits for your action now: a failed run that waits for your
     decision, a paused step, a sign-off or question for you, a plan whose start waits on an
     overlap with work that is stuck, and a held merge once it is due (#4575). A failed run
     whose automatic resume is queued is not here: it is in **Failed**. Nor is a held merge
     that isn't due yet.
  2. **Running**: a step runs now.
  3. **Waiting**: work that has started and waits on something outside it: GitHub's checks,
     a review, its peer, a folder, a retry or a slot for its next step. Its card says what
     for.
  4. **Not started**: no step has started. The plan is queued for a slot, or waits for other
     plans or pull requests first (`wait:`), or for its start time. Its card names what it
     waits for, such as *after plan 4737 (#4476) and pull request #4600*.
  5. **Done**: ended today with every step done.
  6. **Failed**: ended today with a failed step that needs nothing from you now: its
     automatic resume is queued (the card says when), or a later plan superseded it. A
     failed run that waits for your decision stays in **Needs you**.
  7. **Cancelled**: ended today, cancelled.
  8. **Ended before today**: work that ended on an earlier day. Its header counts by
     outcome, such as *12 done, 2 failed, 1 cancelled*.

  A held merge puts its plan in **Needs you** only once the merge is due: its pull request is
  open and the boss would merge it now but for the hold (checks done, no unresolved
  threads, approvals and sign-offs given). Until then the plan stays in the group its work
  gives it, such as **Running** or **Waiting**, and its card says *Merge held: waits for you
  once its pull request is ready*; once due, its row says *Merge held: pull request #N is
  ready to merge*. The **Merge held** filter lists every held plan, due or not.

  Each group is also a **Status** filter chip, and a group with no cards is hidden. Each
  group collapses and shows its count, and what you collapse is kept per profile; every
  group starts expanded except **Ended before today**, which starts collapsed. Its
  toolbar filters by status, kind (plans, single tasks, chat questions, or started by a
  lead, the Inbox or a schedule), the peers and squads the work runs on, repository,
  priority, a pull request and a held merge, and sorts within each group; the find bar
  applies on top, and **Select failed** and **Clear finished** act on the cards shown: see
  [Tasks by status](tasks-groups.md).
  An overlap alone leaves a plan under **Not started** (**Waiting**, if it resumes a run that
  had started), not **Needs you** (#4176). If Proofkin knows the step doing the work, the wait
  links to it and shows its progress. For example:
  *Waiting for #4170 (Update the parser) to merge: both change src/parser.rs. Plan 4269's
  ship step (it resumed plan 4102) runs on belton-devbox2: running check clippy (2 of 3)*.
  The pull request number also shows on the step and on the original plan's card when a
  resumed step follows it. If the work needs a person, ended (failed, cancelled or skipped)
  with no resume pending or going, is paused, waits for a paused peer, or waits for an owner
  to merge, release a hold that is due (**Hold all merges** too) or give a sign-off they were
  asked for, the waiting plan moves to **Needs you**.
  Its strip entry goes to the waiting plan, not the pull request step. **Not a real overlap**
  and **Start without waiting** stay on that plan's card in either group (#1094).
  This doesn't change when a wait ends (#4172): a wait for a pull request clears when it
  merges, not when its step stops. Closing it without merging still needs a decision.
  A strip above **Tasks**, "2 need you", pins what waits for you (a sign-off,
  a merge hold, a question): each item says what, where, why and since when, and stays until
  you resolve it. **Pause live updates** (`aria-pressed`) pauses the feed, Tasks and the run
  stats, and reads "Paused · 3 updates waiting" while nothing moves. Each live region says "Live ·
  updated 12:04:31"; when the event stream drops, the cards stay, marked "last seen", under one
  "Reconnecting…" banner that clears itself, and a part whose peer was lost says **Lost
  contact**, never **Failed** (see [Live data](ux-guidelines.md#live-data)).
  **Waiting for your approval**, **Waiting to start** and **From an idea** sort oldest or
  newest first. The [Inbox page](#the-inbox-page) filters by source,
  state (**Ignored** lists the ignored
  requests with the rest), kind and triage grade and sorts by triage, newest or oldest.
  **Health** filters its monitors by state, SLO and folder and sorts by name, problems or
  availability; **Knowledge** its topics by kind, sharing and TSG status, by name, last
  changed or size; **Skills** by source, the sharing of yours and plugin, by name or yours
  first; and **Schedules** by state and last run, in the order added, by next run, name or
  last run. Each toolbar shows once its section holds more than five items, and the find
  bar's qualifiers match these sections' cards too (`is:incident`, `is:tsg`, `is:plugin`):
  see [Sorting and filtering the Tasks pane's sections](tasks-section-filters.md).
  **Health** and **Knowledge** open at once from the health dashboard's state as last worked
  out (for up to 15 seconds): `GET /api/ops` reads the monitors, incidents, runs, audit log and
  knowledge base in the background, when that state is stale and a page asks, and as soon as
  something in it changes (a monitor, a topic, its sharing). It says when that was
  (`state_at_ms`, null until the first time) and whether a refresh runs now
  (`state_refreshing`); `?refresh=1` starts one at once, and the pages load again by
  themselves when the state changes (#3180).
- **Plan** mode: write a [plan](plans.md#squads-and-plans) in the six-row box (Enter adds a line,
  Ctrl+Enter runs it). **?** explains the syntax and shortcuts. **Plan options** holds tracking,
  kind and the plan's model and reasoning choices. Use **Open editor** for a page of its own
  with four views of the same plan:
  - **Builder** (forms, no syntax to learn): what must be true (claims), then a card per
    step, an agent task, a team task (handed to a peer's [team](plans.md#team-steps-handing-work-down-a-level);
    only folders that take team steps are offered) or a sign-off: who does it (connected peers, their folders and
    squads, `#any` too in each folder a peer shares with you, or [Microsoft 365 Copilot](plans.md#asking-microsoft-365-in-a-step-workiq)), what to do, the [agent](lifecycle.md#agents) it acts as (with what that agent brings),
    skills (picked from a list with what each is for), the checks
    the folder offers (and the built-in ones), the claims it proves, the steps it waits
    for, and more options (tries, model, knowledge,
    [Microsoft 365 search](plans.md#microsoft-365-search-in-a-step-workiq), MCP servers, when to cancel it, its
    issue when runs are [tracked](lifecycle.md#tracked-work), and how
    far down a team task may go). It can't hold the
    usual mistakes: a task proves claims only once it has a check, a step can't wait for
    one that waits for it, renaming or removing a step or claim updates what refers to
    it, and what a card still needs is said on its field. **Run plan** goes to the first
    field still missing.
  - **Text**: the plan as text, with everything it can use beside it. A click adds to
    the step your cursor is on, in the place the plan syntax expects (skills you click
    add up, who runs it is replaced), or starts a new step on an empty line, then
    selects what to type next.
  - **Describe**: say what the plan should do (or name an issue, or a work item in Azure
    Boards), and your profile's model writes it into the other two views, checked; with a
    plan in the editor, say what should change. **Draft with a model…**, beside **Start
    from a playbook…**, opens the editor here. **Model** and **Reasoning** start on plan
    drafting's own defaults (**Settings › Models and providers › Drafting plans**): high,
    shown as "high (drafting default)", not the agent's default for tasks. While a draft runs,
    the page says how long it has run ("Drafting for 2 min 10 s · at high this usually takes
    2 to 5 minutes"); the usual time is measured from recent drafts at that effort, and shows
    once there are enough of them. **Stop** ends the model's run on the agent, not only the
    page's request, and leaves the editor and what you wrote as they were. See
    [Drafting a plan with a model](plans.md#drafting-a-plan-with-a-model).
  - **Graph**: the plan's steps drawn from its text and drawn again as it changes, with the
    plan check's problems marked on their steps (red for an error, amber for a warning).
    See [The plan graph](plans.md#the-plan-graph).

  The plan editor is a page, not a dialog:
  - **Its address** is `#plan/edit`, and each view has one: `#plan/edit/builder`,
    `#plan/edit/text`, `#plan/edit/describe` and `#plan/edit/graph`. The address names the
    editor and its view, never the plan's text, so a link you share opens the editor, not
    your plan.
  - **Its ways in**: **Open editor** opens the message box's plan in it, **Draft with a
    model…** (and a Board item's draft) opens it on **Describe**, and a lead's **Edit plan**
    opens the plan the lead asks to run. **Start from a playbook…**, **From an issue…** and
    a run's plan from a step's work put the plan in the message box, where **Open editor**
    takes it; **Schedule…** in the page takes its plan to the schedule.
  - **The header** says what the page edits and has a **Back** to where you came from. The
    browser's Back and Forward move between the views and out of the page.
  - **Run plan** stays in the page's sticky footer, in view at any height. A started plan
    returns you to **Tasks**, with the new plan's card in view.
  - **Your work is kept**: the plan's text, the view you were on and **Describe**'s fields
    survive a reload, Back and Forward, and a second tab.
  - **Unsaved changes** are said on a line in the page. Leaving with any asks first: the
    browser asks before a reload or a closed tab, and the page asks before Back or another
    screen; you can stay, or discard.

  The plan is checked as you go, and problems with a clear fix come with a button that
  makes it (in the builder, on the card they are about).
  In Plan mode and the editor's Text and Builder views, the problems panel shows the check
  of the current text. While you edit, **Checking the plan…** replaces the previous result
  and the panel is marked busy for screen readers. Late answers for older text can't change
  the panel, the underlines, the note at the cursor or the fixes on Builder cards.
  **Run plan** checks the plan again before it runs.
  The editor never loses work: the plan, the view you edit it in and Describe's fields are
  kept in your browser as you change them (never in the page's address), and come back when
  the editor opens again after a reload, Back or Forward, or in another tab of the same
  browser profile. Tabs with the editor open follow each other's changes, and opening
  another plan while one is unsaved asks **Replace your unsaved plan?** first. While what
  you changed hasn't run or been scheduled, the editor's footer says **Unsaved changes to
  this plan**, the browser asks before the tab closes or reloads, and leaving the editor
  (its **Back**, the browser's Back, another screen) asks **Discard your changes to the plan?**:
  **Keep editing** stays, **Discard changes** puts the plan back as it opened, Describe's
  fields too. A draft started from Board items opens on that item's issue, so Discard keeps
  it, and never brings back the issue of an older kept draft (#2894). The kept plan
  is forgotten once it runs, is scheduled or is discarded; a run that fails keeps it, and the
  page stays, saying so.
  As you type a plan, in Plan mode and in the editor's Text view, each part has its color:
  settings such as `track:` and `kind:`, step names and the steps `after` names, claim ids,
  `approve`, `pr` and the other step kinds, who runs it (`@peer:folder`, `#squad`), option
  keys (`verify=`), issues (`#12`) and `// comments`. The colors are the theme's, readable in
  the light and dark themes, and never say anything alone: an option key a step doesn't take
  (where the step's text starts), a step name or claim id the plan can't use, and each
  problem the check reports are underlined on their line (wavy for an error, dotted for a
  warning), and what is wrong is said under the plan where the cursor is, and in a tooltip
  when you point at it. The text box is still the browser's own, so undo, typing in any
  language, spell check and screen readers work as always; without JavaScript, or if the
  colors fail, it is the plain text box.
  As you type who runs a step, the same boxes suggest: after `@`, the peers (online ones
  first) and the folders they share with you (`@belton-devbox:proofkin`), `@workiq` and
  `@me`; after `#`, the squads (`#any`, `#dev`, `#any:proofkin`). Each says whether it is
  online (a squad, how many of its members are), and only those the step can use are
  offered: `@me` for a sign-off (`approve @me`), a folder for a pull request step, a peer
  for `online`, `pause` and `offline`. After `#` in `issue=` or `track:`, they suggest the
  issues of the plans in Tasks with their titles (`#N` in the repository the plan tracks
  in, `owner/repo#N` in another; typing words of a title finds it too). After an option's
  `=`, its values for the step's `@peer:folder` or `#squad:folder`: `verify=` the folder's
  checks, `mcp=` its MCP servers, `skill=` your skills, `model=` the models its peers let
  the step pick and `effort=` the levels that model supports. After `after` (and each
  comma) and `apply=`, the plan's step names, each with who runs it and what it does;
  `apply=` offers only the steps it runs after that have work to start from. Typing more
  narrows the list. **Up** and **Down** choose, **Enter** or **Tab** inserts (with the
  list open they don't run the plan, start a line or leave the box), **Esc** closes it,
  and a click picks one. A value in a list (`after`, `verify=`, `skills=`) is inserted
  without a space, so you can type a comma and the next. **Ctrl+Z** takes an inserted
  choice back. Screen readers announce the list and each choice, and keys typed while an
  input method composes stay with it.
  The same list helps as an editor's IntelliSense does, each choice with what it means in
  one line: typing a word after who runs a step suggests the options that step takes
  (`verify=`, `skill=`, `model=`, `attempts=`, …; a `pr` step only `reviewers=`, `draft=`,
  `merge=` and the others a pull request takes), and choosing one inserts `verify=` and
  shows its values; at the start of a line, a new step and the settings the plan may still
  have (`kind:`, `about:`, `track:`, `model:`, `claim:`, `retro:`, …); after a step's name
  (or its `after` list), the step kinds (`approve`, `team`, `pr`, …). **Ctrl+Space** opens
  the suggestions where the cursor is, even with nothing typed yet, and says so when there
  are none. Pointing at a colored part of a plan shows what it means in a tooltip (with
  what is wrong there), and with the cursor on it, it is said under the plan: what a
  setting or an option does, what a step kind is, who runs a step (or signs it off) and in
  which folder, the steps it waits for, the claim it proves. The meanings live with the
  plan check's own words, and a test keeps them equal to the words the plan parser takes.
  Under **Plan options** in the composer or beside **Run plan** in the editor, **Model** and **Reasoning** choose
  defaults for the whole plan. The choices write `model:` and `effort:` into the plan
  before its claims and steps; choosing a peer default removes the corresponding line.
  The menu offers the models the steps' peers allow in common, counting online squad
  members. If the steps use different providers, choose each step's model in the editor;
  you can still pick reasoning for the plan. A step's own `model=` or `effort=` always wins.
  Steps show which steps they wait for, and skipped steps are flagged. **Schedule…** runs
  the plan on its own at set times ([scheduled plans](plans.md#scheduled-plans)). When you're
  signed in to GitHub, **Track on GitHub** lets you pick a **New issue** (with a sub-issue
  per step), an **Existing issue…** (`#N` in **Repository**, or `owner/repo#N`), or
  **Don't track**. For a run tracked in Azure Boards it is **Track in Azure Boards**, with
  **New work item** and **Existing work item…** (`#N` in the project, or
  `ado:organization/project#N`, as a draft for a work item writes it), and needs no GitHub
  sign-in ([A work item you name](azure-devops.md#a-work-item-you-name)).
  **Repository** shows the plan's tracking destination. Type another
  `owner/repo` to set `tracker:`; clear it or enter the linked default to remove that
  line. With no link or repository named, the note says the run won't be tracked.
  Otherwise it names the repository, who can read its issues, the board and the assignee.
  The editor looks up an existing issue as you type, with a warning if it is closed
  (running reopens it) or missing (the plan would run untracked). Run plan and Schedule…
  ask for a missing issue number. **Kind**, beside it, says what kind
  of work the plan is (*None*, Bug, Feature, Enhancement, Docs or Task): it writes the
  plan's `kind:` line, and *None* removes it. When the run is tracked, the line under it
  says what that does: *The run's issue is labelled `bug` (and typed Bug where the
  repository has issue types).* For an existing issue it says that the issues the run
  makes for its steps get the label, and that the issue keeps its own. The Builder and the
  Text view keep the `kind:` and `about:` lines as written; edit the description in the
  Text view. Open **?** for **What is a plan?** or the playbook's explanation. It stays
  folded until you open it, then scrolls inside the help without moving **Run plan**.
- **Knowledge**: the knowledge base's topics and TSGs. **Import from Microsoft 365** does
  what `proofkin kb import workiq` does: you name the topic, say what to look for and where
  (all of your Microsoft 365, or your mail, meetings, files, Teams messages, people or
  connectors) and whether to replace a topic of that name, and, under them, how many
  characters to keep (1,000 to 64,000; 16,000 by default) and how many results (empty: all
  that fit). The dialog checks those on the field, saying what's wrong next to the buttons,
  and says how many results were kept, with their labels, and how many were withheld, or
  why nothing was imported; when it cut the text, where and about how much wasn't kept, and
  when you asked for fewer results, how many were left out. A cut topic shows a **cut**
  badge next to its size in the list (and its button says so to a screen reader). The
  dialog follows [the UX guidelines](ux-guidelines.md): labels above the fields, hints
  below, keyboard and focus as in the other dialogs, and the badge's colors meet WCAG AA in
  both themes. The topic keeps where it came from, so it goes only to peers whose Microsoft
  365 grant covers its labels: its line in the list shows them (*Microsoft 365 · General*),
  and says so when hovered. The page says *no label information* where the label is
  `unknown`: such a topic is **Private** until you give it a sharing scope, and no peer's
  grant includes `unknown`. Open a topic and choose **Edit** to change its text, with a
  preview and the size it will have (`PUT /api/kb/{topic}` with the whole `text` and the
  `version` it was read at). If the topic changed since you opened it, nothing is
  overwritten: **Reload topic** reads it again, and asks first if you typed something. A
  Microsoft 365 topic shows its origin and labels, which an edit keeps. A troubleshooting
  guide shows its monitor, match, fix, verify and status as fields, with the fix and verify
  picked from the checks of the folder its monitor runs in (of every folder for any monitor),
  and saving writes them in its front matter.
  `plan-lessons` and `owner-decisions` have their own editors instead. A topic that a
  stand-in source refreshes, and `ops-summary`, say that the next refresh or
  `proofkin kb learn` replaces your edit. Choose **Delete topic** to do
  what `proofkin kb remove <topic>` does (`DELETE /api/kb/{topic}`, with the page's access
  token). The confirmation names the topic and its size, and the
  [stand-in](stand-in.md#stand-in) topics that answer from it: one with no other knowledge and no MCP
  tools then only takes messages until you change it, and the toast says so again. The
  list redraws without the topic. `plan-lessons` shows each lesson's counts, with
    **Useful**, **Not useful**, **Pin** and **Delete lesson**, and **Add lesson** for your own
    (see [Plans learn from their runs](plans.md#plans-learn-from-their-runs)); it also has
    **Delete topic**, which deletes them all. `owner-decisions`, your decisions, shows each
    with when and where you said it, with **Edit decision**, which puts its words in a field
    in their place (**Save decision** dates it now, said on the Knowledge page), and
    **Delete decision**, which asks first (`PUT /api/kb/owner-decisions/{id}` with
    `{"text": ...}` and `DELETE /api/kb/owner-decisions/{id}`, with the page's access token,
    each audited). It has no **Delete topic**: your decisions change one at a time, and a
    lead adds or changes one only as you approve it
    ([Your decisions](owner-decisions.md)).
  Each topic's line, and each skill of your own under **Skills** (and in **Plugins &
  tools**), shows its sharing scope, who plan steps may give it to (#1551): **Private**,
  **Own peers**, **Named peers** or **Any peer**. The section says once that topics and
  skills from before scopes keep **Any peer** (a new topic starts as **Own peers**) and that
  Microsoft 365 labels still apply on top. Open a topic or skill to change its scope under
  **Sharing** (`PUT /api/scopes/topics/{topic}` or `/api/scopes/skills/{name}`, only with
  the page's access token): the choices are in
  [Seeing and changing a scope](knowledge-sharing.md#2-seeing-and-changing-a-scope). On an
  agent that runs other people's tasks, the knowledge their agents sent
  waits under **Shared with this agent**, each topic and skill by its name, size and hash:
  **Keep selected** keeps the topics you check, under the names you give (asking first
  before it replaces one of yours), and the lesson this agent's memory held back from the
  task if you check it; **Keep nothing** drops it all. Until then this agent keeps none of it.
  [Sharing your knowledge with peers](knowledge-sharing.md) has the details.
  - **New topic**, beside **Import from Microsoft 365**, does what `proofkin kb add` does, and
    more. **Name** is checked as `kb add` checks it; a name that exists asks before it
    replaces that topic, as an import's **Replace** does. One row, **Write it**, **A file**
    and **A link**, says where the text comes from, and the dialog keeps its height
    whichever you choose:
    - **Write it** is Markdown in a box that starts at about 8 lines and grows with its
      text. **Edit** and **Preview** switch between the text and how it will look
      (**Ctrl+Shift+P** too): headings show as headings, code has no ligatures, and a note
      says that diagrams (Mermaid) show as code, not drawn as in Documents. One line under
      the box has the Markdown hint on the left and the size on the right.
    - **A file** (Markdown, text, PDF or Word, at most 10 MB, read as a
      [stand-in](stand-in.md#a-topics-sources) file source is) is chosen in a drop area:
      drop it there or press **Choose a file**. The area then shows the file's name and
      size, with **Remove**.
    - **A link** is a web page or a GitHub file, fetched once under the stand-in's link
      rules: `http` or `https` only, never a private, loopback or link-local address, at
      most 5 redirects, 2 MB and 30 seconds, text only.

    Of a longer file or page it keeps the first 64,000 characters, and the topic
    ends with a line saying so. A file's or page's own front matter stays part of its text: it
    never becomes the topic's, so it can't mark the topic as a troubleshooting guide or as
    Microsoft 365 content; and neither replaces a topic from Microsoft 365, whose origin and
    labels it would remove. **Sharing** is **Own peers** unless you pick another scope or
    **Personal** (see [Seeing and changing a scope](knowledge-sharing.md#2-seeing-and-changing-a-scope));
    a topic that is replaced keeps the sharing it has.
    The text box, here and in **Edit**, starts at 8 lines and grows with the text to 60% of
    the window's height, then scrolls. Beside its hint it shows the size the topic will keep
    as you write it (a file's or a link's once it is saved), and it says when the topic, with
    the heading and the envelope a step's prompt puts around it, is over the 24,000
    characters a step's `context=` takes, so `context=` leaves it out. Secrets are redacted
    as `kb add` redacts them, and the topic keeps where its text came from: *added in the
    web UI*, the file's name or the link.

    A field's problem replaces its hint while it stands, and is checked when you leave the
    field and on **Save**; a field left empty waits for **Save**, as does **Named peers** with
    none picked, checked again as you leave the sharing's fields; and nothing is checked on the
    way to **Cancel**. When more than one field has a problem, the footer says how many
    and links each (*2 problems: Name, Who gets it*); a link scrolls to its field. After
    **Save**, the dialog stays with **Open topic**, **New topic** (an empty form for
    another) and **Close**.
  - Topics another feature writes say so, and point to their own way to change them:
    `plan-lessons` and `owner-decisions` have their editors (above); a stand-in source's
    topic (`<topic>-source-N`) is replaced by its next refresh, so change it under the
    stand-in topic's **Its sources**; `ops-summary` is replaced by the next `proofkin kb learn`
    (the agent also refreshes it every hour).
  - The **filter** above the list finds topics that contain all the words you type, as
    `proofkin kb search` does.
  - The API, with the page's access token as `DELETE /api/kb/{topic}` has:
    `PUT /api/kb/{topic}` with `{"text": ..., "version": ...}` edits a topic, refused once it
    changed since `GET /api/kb/{topic}` gave that `version`, and keeps the blank space the
    text starts and ends with; without `version` it adds a
    topic, or replaces one with `"replace": true`. `POST /api/kb/{topic}/from` does so with
    the text of a file (a multipart form with `file` and, to replace a topic, `replace`:
    `true`) or of a link (`{"link": ..., "replace": ...}`). Both answer with the topic's size,
    what it takes of a step's `context=` (`context_chars`), sharing and new `version`. A refusal says why and names the `field`: `owner-decisions` or
    a name `kb add` refuses (`topic`), a topic that exists without `replace`, a stale
    `version`, a `file` or `link` the stand-in rules refuse, a text that drops or changes a
    Microsoft 365 topic's `origin` or `labels`, and a troubleshooting guide that doesn't read
    (`text`) or whose `fix` or `verify` isn't a check of its monitor's folder.
    `GET /api/kb?q=WORDS` lists the topics that contain all the words. Each change is an
    audit line: the topic, that it came from the web UI (and from which file or link) and its
    size, never its text.
- **Schedules**: whether failed runs resume on their own and who answers your sign-offs now,
  each linked to its setting. Then each schedule in plain words, its next run, its last
  run's result (with a link to the evidence run), and Run now, Pause/Resume, Edit and
  Delete. A running
  schedule's card shows the start time and **Show in Tasks**, which opens that
  schedule's own plan in Tasks, also after Run now or after the boss restarts and recovers
  the run. It expands a collapsed group and focuses the plan's card; if the filters or the
  find hide it, the usual **Clear** prompt appears. The link comes only from the plan the
  schedule launched or recovered, never from its name or plan text, so without a known
  active plan there is no button, and a replacement schedule with the same name never links
  to the old plan. If live updates are paused and the plan hasn't appeared yet, resume
  them to see it. A skipped slot stays visible beside the running plan. When the run ends,
  the card replaces **Show in Tasks** with the verdict and **Open run**, which opens that
  run's saved evidence. A run with no claims whose steps all ended done shows **done ·
  nothing proven** (`unverified` in `GET /api/schedules`, as
  `last_status` and as the `status` of each entry of `recent_runs`): it is neither passed nor
  failed, and a run whose claims were proven stays **Passed**. A run that a step's answer
  failed (`expect=`, or a last line `NOT DONE: <why>`) shows **Failed**, with the model's
  reason on the step's card. When the schedule's plan has no claims and no `expect=`, the
  plan check warns when you save it: *nothing in this plan can tell a run that did its work
  from one that didn't: add expect= to its step*. To fix it, **Edit** the schedule's plan and
  add `expect=*word*` to the step, naming a word only a finished answer says, and tell the
  step to answer with it ([more](plans.md#a-scheduled-run-that-proved-nothing)).
  **Pause** and **Resume** keep focus on the same button. **Delete**
  moves focus to the next card (the previous one if you deleted the last), or to the
  **Schedules** heading when none remain. Times use your browser's format (for example,
  **9:00 AM**) in the agent's zone, named beside the times if yours differs.
  The dialog checks the plan before saving it and focuses the field that needs correcting.
  If the plan has a step that waits for a person (a sign-off by someone, or a merge held or
  left to the owner), the dialog warns that each run waits and the schedule skips its slots
  meanwhile, and saving needs a confirmation. A sign-off delegated to the boss's model
  shows a warning that says so, with no confirmation. `POST /api/schedules`, and
  `PUT /api/schedules/{name}` with a new plan, take
  `confirm_waits: true` to confirm. Without it, such a plan gets a 400 with `error` and
  `waits`, a list of `{step, warning}`. The 400 and the answer to a saved schedule both
  carry `delegated`, a list of the same form for sign-offs that go to the boss's model.
  `POST /api/schedule-check` answers both lists under `person_waits`.
  **Custom (as text)** accepts day lists with or without spaces, like `mon, wed 17:00`.
  See [Scheduled plans](plans.md#scheduled-plans) for clock changes and retries.
  While the card is in view or **Get started** is open, the list refreshes when a run
  starts, retries or finishes. Only one read runs at a time. All changes announced during
  that read share one follow-up. If both views are hidden, the refresh waits until either
  shows. An action's result shows as soon as the agent answers, and a finished run shows even
  while a save is still checking its plan or more changes keep arriving. When actions
  overlap each other or a read, the page checks the list again once
  they finish. A late reply can't undo **Pause** on screen or hide a finished run's verdict
  and **Open run** link. If a read fails, the page shows the error and the next refresh
  tries again.
- **Plugins & tools**: import [plugins](security-model.md#plugins-skills-agents-and-mcp-servers-packaged-together)
  (review what one contains first; importing runs nothing), offer, pause, change or remove
  [MCP servers](security-model.md#mcp-servers-owner-controlled-tools-for-peers-tasks) in your shared
  folders (by hand, from an MCP configuration file or from a plugin), and add or remove
  your own skills and agents.
- **Agent factory**: your [factory agents](lifecycle.md#the-agent-factory) and drafts: start one from a
  template or your words, edit and check its blueprint, evaluate it (the estimate first, then
  live progress) and read its evaluations (the gate, each model's results, the failing runs);
  release, deploy, roll back and retire it, watch it for drift, improve it and publish it.
  Each agent is one button that opens it, with a line saying what needs your attention;
  retired ones are under **Retired (N)**. **From peers** opens **Agents from peers**: what
  peers publish to you, to import, and what you share, and with whom.
- **Connect other agents**: let agents on this computer (VS Code, Claude Code, any MCP or
  A2A client) hand work to your peers: turn it on or off, copy the addresses and ready-made
  client setups, show or replace the token ([Connect other agents](connect-other-agents.md)).
  Their tasks show up under **Tasks**, marked *asked by another agent*.
- **Squads** (in **Settings › Peers and allowlist**, below the allowlist): one row for each
  squad, with `#name`, its members' avatars with their online dots and how many there are (*4
  members · 3 online*), and **Members**, **Edit…** and **Remove**. **Members** lists them under
  the row, each once, with whether it is online and what it runs. **Edit…** changes who is in
  it, and **New squad** creates one. The squad dialog says what each peer would take as a member
  (its providers with their default model and reasoning, and the folders it shares with you,
  marked when they have a team plan), or why no step can go to it: an agent that only delegates
  (no providers, no team plan) takes none, and the row marks it **takes no steps**. A squad
  whose members all take none isn't saved.
  The built-in **#any** comes first and says *every peer on your allowlist*, with how many
  there are and how many are online, and doesn't list them again. It
  has no **Edit…** or **Remove**, and **New squad** refuses the name `any`. A squad named
  `any` saved before `#any` was built in says that it hides it, and offers only **Remove**.
  A peer's **Typical check times**, a short line of how long its checks typically take by
  folder and which last timed out, are in the peer's details in the allowlist (see
  [Squads and plans](plans.md#squads-and-plans)), once for the peer however many squads it
  is in, and in a tooltip on the member.
  Digital workers show their owner and role in the peer list.
- **Waiting for your approval**: approval requests from plans (yours or teammates'), with
  what you're approving and Approve / Reject (a rejection needs a reason), and **Ask for
  changes** where the sign-off allows another round (it needs a note saying what to change).
  A plan step that would take a topic or skill of yours to a peer outside its sharing scope
  waits here too (#1551), named by its name, scope, size and hash, the peer, the step and why,
  never its text: **Share once**, or choose under *Its scope after sharing* to widen its scope
  for good to the peer or a squad of yours it is in (**Share and widen scope**); or **Refuse
  and run without it**, or **Refuse and stop step**, which asks first
  ([more](knowledge-sharing.md#4-approval-beyond-the-scope)).
- **Evidence runs**: every plan run, and every task kept as evidence, with what it was
  about and its verdict. Open one and the dialog shows **Loading the run…** right away,
  with the title, verdict and step counts it already knows. Opening it again while it loads
  shares the same request. Once it finishes, reopening reads the run and checks its signed
  steps again. If the read fails, the dialog says why and offers **Try again**.
  Opening a run doesn't look through the profile's pull request receipts or check where
  to run steps again.
  Below the verdict, each [wait released by hand](runs-and-audit-search.md#get-apiruns)
  shows what the plan waited for, the action, who took it, where from and when in local time.
  Read its report (claims, checks, commits, signatures)
  or **Download** its `run.json` for anyone to verify
  (`proofkin runs verify --file`). Its work can go in a pull request from there
  ([after the run](pull-request-steps.md)), or a new
  plan can start from it before it is merged (**Build on it…**, `base=RUN:STEP`), even once
  your repository moved on: its work is merged onto the repository as it is now, conflicts
  left for the step's model. In **Tasks**, the run's card then says *Continued in plan N ·
  running* (or *done*, *stopped*), a link to that plan's card, and the plan's card says
  *Builds on plan M's run*, linked back. While that plan runs, **Resume…** and **Try again**
  on the run's card ask first (*Plan N already builds on this run's work*), since they would
  do the same work again. Results
  that carry valid signed evidence show **Signed ✓**. A step that searched Microsoft 365
  (`workiq=`) or asked it (`@workiq`) shows where its work context came from: how many
  results were kept, with their labels (*no label information* for those Work IQ gave
  none, such as an answer without citations), and withheld, and each source's title, kind,
  label and link, never what it said. **Performance**, beside the list's count, opens **Run
  performance**: where the plan runs' time and premium requests went, and what held each run
  up ([the run performance ledger](evidence-driven-development.md#the-run-performance-ledger)).
- <a id="web-ui-resume"></a>**Resume…**: a plan whose run stopped (a step failed, was
  cancelled or didn't run) has **Resume…** on its card in **Tasks** and in its evidence
  run ([resuming a run](plans.md#run-resume)), which says why instead while the run is being
  resumed or if it is another agent's. Opening the evidence run doesn't wait for
  a resume preview. Each time you open **Resume…**, the dialog shows **Loading the resume
  preview…** while `GET /api/runs/{id}/resume-preview` checks the saved work. It then lists
  the steps it reuses and those that run, each with why. The boss checks the 20 newest runs
  that can be resumed ahead of that, when it starts and as the runs are listed, so the first
  preview of one of them shows about as fast as a repeat one, in about 2 seconds for a run of
  a few steps. The first preview of an older run, or one opened before the boss has got to it,
  can take longer. The agent checks the saved run again whenever one of its files has changed,
  and **Resume run** always checks the run first, so a run that fails that check doesn't
  start, whatever the preview showed. You can edit the choices or start
  the run while **Checking other peers and folders…** is shown. **Runs on** choices appear
  in place as `GET /api/runs/{id}/resume-preview/placements` answers, without disturbing
  your edits or focus, and the line then says **Finished checking other peers and
  folders.** Closing the dialog stops the checks that haven't started. While **Resume run**
  starts the run, the choices and the note can't be edited; if the start fails, you can
  edit them again. If the choices can't load, the dialog says why beside them and
  you can still resume without moving a step. If the agent finds the run can no longer
  resume (for example, another tab already resumed it), the dialog explains why and
  disables **Resume run**.
  For each failed step, choose how it goes on: **Run it again** (the default),
  where it ran or on another peer or folder the plan check accepts (`#any:folder`
  among them; for a step with `apply=`, the peers other than the one that made the applied
  work first), or **Send its
  work back with its result**, offered only when the step builds on a model step's work.
  Then the steps that made that work are done again first, and the steps after them run
  too; the lists follow your choice. While work is sent back, an optional note goes with
  it. A step its timeout cancelled says how long it ran and had waited (*Its timeout=1h
  cancelled it: it ran 1 h and had waited 44 min.*). Each failed or cancelled step says what
  it took the last time it ran, from the run's ledger (*Last time it took 2 h 20 min on w1:
  1 h 40 min of model time and 40 min of checks, in 1 attempt.*), and under **Run it again**
  offers an optional **Timeout**, written as in the plan (such as `90m`, `2h` or `1d`; at
  most 7d), filled in with the one it ran with; for a step its timeout cancelled, with twice
  that, beside the one it ran with (*instead of 1h*). Left empty, the step keeps the one it
  ran with. An availability step takes none. A failed step that runs a model also has a
  **Model** and a **Reasoning** list: what its peer allows, or its squad's members, where you
  have it run, with **Another model…** to type a name. Each starts with what the step ran
  with (*light (as it ran)*), which keeps it; choosing another place shows that place's lists.
  For a squad, **Reasoning** has the levels of its members that take the chosen model.
  Choosing a model or level checks the step's places again, and **Runs on** then lists those
  that take it. A place chosen before that can't is dropped, and the dialog says so.
  **Resume run** checks the signed work and placement again, without relying on the
  preview, and starts the new run, whose steps show in **Tasks**. If resuming is
  refused (the run is being resumed already, say, a record it would reuse doesn't check
  out, a new timeout is over 7 days, or no peer that can run the step allows its new
  model), the dialog says why in the agent's words,
  naming the step. A run and the runs that
  resume it are one card in **Tasks**: each resuming run shows inside the card of the run it
  resumes (a second resume inside the first), titled with how it started, such as
  *Resumed automatically · try 1 of 2 · plan 71 · resumes plan 70* or *Resumed manually ·
  plan 72 · resumes plan 71*. The outer
  card's bar and line show the newest run's state (*3 of 4 steps done · ship running in plan
  71*), and a failed or cancelled step of an earlier run shows **resumed**, linking to the
  plan that took it up. Only the newest run offers **Resume…**, once it has stopped: an
  earlier run has no Resume…, and its title line links instead to the run that resumed it
  (*Resumed in plan 71*, while that run goes on and after it ends). A plan that builds on a
  run's work (`base=RUN:STEP`, or **Build on it…**) shows on that run's family card as
  *Continued in plan N*, with its status and a link, as *Resumed in plan N* does; plan N's
  card says which run it builds on. While such a plan is running, **Resume…** and the steps'
  **Try again** say so first (*plan 2091 already builds on this run's work*), since either
  would start a third copy of the work. A family that a running or waiting plan builds on
  stays when you **Clear finished** (the Clear selected bar says *Plan M is continued in plan
  N: it stays while that plan runs.*), and goes with the next **Clear finished** once that
  plan ends. A cleared run can still be opened from the continuing plan's card (*Builds on
  run R*). A stopped run whose work goes on in another plan leads its card with that plan
  (#2785): *Its work goes on in plan 71 · ship (#4170) runs there on worker*, linked, for the run that
  resumed it or a plan that builds on its work, and *Its work was done in plan 74 · pull
  request #9* for a later plan on its issue that passed with its pull requests merged, the
  same plan the tracker names when it closes the stopped run's leftover step issues as not
  planned. A failed run superseded so says *No longer needed: #2698 fixed by plan 74 (#9)*,
  leaves *Needs you*, and its **Resume…** asks first; only once later plans finished every
  issue it worked on (#2975). Until then it stays in *Needs you* and says which they finished:
  *#10 finished by plan 74 (#9); still to do: #20*, each issue with the plan that finished it
  (*#15 by another plan*). A resumed step's chip on the old card
  says *in plan 71* and goes there. How it stopped is history under it (*Earlier, ship was
  cancelled by you at 11:08 PM.*); only a stopped run whose work goes on nowhere still says
  *Cancelled by you.* A stopped run the boss will resume by
  itself says so: *Resumes automatically at 12:10 (try 1 of 2): belton-devbox stopped before
  it finished the task*, with **Resume now**, which starts that resume at once as a manual
  resume, taking it over. Its button says **Resuming…** while the request runs, a second
  click sends nothing, and a refusal shows under it in the agent's words; once the resume
  starts, focus moves to the new run's card. With automatic resumes turned off under
  **Plans**, a stopped run's card says so instead (a plan's own `resume: off` isn't shown
  there). The nested runs are a labelled list inside their card, so Tab and screen readers
  follow the nesting; a disabled **Resume…** names its reason as its description; the
  *resumed* status uses the info colors, which meet WCAG AA in both themes. The page reads
  all this from `GET /api/state` and `GET /api/runs` (`auto_resumes`, `run_links`); it
  infers none of it. The evidence run of a run links the run it resumes and the run that
  resumes it, and the **Evidence runs** list says so too. On a failed or cancelled step of a stopped
  run, **Try again** resumes it with the default choices (for a failed review that may not
  change files it only runs the same review again, as its title says; **Fix with these
  findings** beside it resumes the run with that review sent back, see [a review that changes
  nothing](evidence-driven-development.md#review-that-changes-nothing)). The button you clicked says **Resuming…**
  while the request runs. If the run has no saved record, the card says why you can't retry.
  While the run still goes on (#2961), a failed step's card says what happens next. Where an
  automatic resume follows, it says when, with no action (*Tries again when `add` ends
  (automatic resume 1 of 2), with twice the time*), and the plan stays out of **Needs you**.
  Otherwise it says which steps still run and offers **Try again when the run stops**: it
  opens the Resume dialog to queue a resume, with its choices (the step, **Run it again** or
  **Send its work back with its result**, and for a step its timeout cancelled how much more
  time it gets), sent to `POST /api/runs/{id}/queued-resume`. Proofkin makes that resume as
  soon as the run's last step ends; meanwhile the card says *Queued: tries again when `add`
  ends, with twice the time*, the plan stays out of **Needs you**, and **Cancel retry**
  (`DELETE /api/runs/{id}/queued-resume`) takes it back. Beside it, a step that timed out
  after making progress (kept work or edits) also offers **Try again now** (#2962): it runs
  the step again at once in the running run, from its kept work with twice its timeout, and
  the steps skipped behind it go back to waiting. A step that failed for another reason,
  such as a check that found a problem, doesn't offer it, and the action refuses it with
  the reason. The retry survives a restart of the boss. If the run hasn't taken it yet, the card
  says *Asked: the run takes it at its next look*; if the page stops waiting for the answer,
  or the connection drops before it, *The
  boss may still try step `add` again: its card changes when it does* (#4431). The button stays
  away until the step's state changes. Once resumed, the step says **Resumed in plan N** (or **run**, when
  its plan isn't listed) and links to it, adding how the same step ended there when known (for example, *pull request #646
  merged*). A team run you led for a peer's team step is that peer's to resume, with the
  plan the step is in.
- **Audit log**: peer tasks on agents with `--serve`, the boss's delegated sign-offs, and
  each topic or skill of yours a plan step shared with a peer (by its name, size and hash,
  with who approved it beyond its scope, never its text), updated live.
- **Get started**: a new agent (nobody on its allowlist yet) shows its first steps in
  place of the empty conversation: share your ticket, add a teammate's, create a
  digital worker, start an app with **New repository**, or make an app of several
  repositories a [project](plans.md#projects-an-app-of-several-repositories) (done once there is
  one). When a shared folder's linked repository has no CI workflow, a step says so and
  offers **Add CI…** and, for a folder that takes pull request steps, **Merge on checks**
  (see [Repositories without CI](lifecycle.md#repositories-without-ci)).
- Times show their day when it isn't today ("Yesterday, 9:25 PM", "Nov 18, 9:25 PM").
- A task's prompt and a team step's text show as Markdown (code spans, bold, italics,
  links to web addresses, in bold and italics too, autolinks such as `<https://…>` shown
  without their brackets, lists, paragraphs; markup in the text stays text). A long prompt
  is cut at about four lines
  with a fade until **Show all**.
- **Edit / Preview**: in Chat and Lead, **Edit | Preview** sits in the card's footer
  with **Send** at the right. In a sign-off's note, **Add a skill** and the plan editor's
  **Describe** tab (both its goal and its **What should change?** note), it sits at the
  top left. It's one radio group, so screen readers announce which option is checked;
  the arrow keys switch too. Run task takes plain text and Plan uses its own syntax.
  **Preview** shows
  the text in the box's place as it will look
  (a message in its bubble, a note as the audit log shows it, a skill without its front
  matter, a task's text as its card shows it). `#` to `####` headings each have their own
  size, and code keeps its characters (`-->` never turns into an arrow). A Mermaid diagram
  shows as its code, and a note above the preview says so. **Ctrl+Shift+P** switches while the box,
  its preview or the switch has the focus; switching back keeps the text, the cursor and
  where the box was scrolled. The preview is in the tab order, so it can be scrolled and
  read by keyboard and screen reader. A short hint (under **?** in the composer) says what it
  takes: Markdown (`**bold**`, `*italic*`, `[link](https://…)`, `` `code` ``) and
  **Ctrl+Shift+P** to preview, and in the chat composer that `@` mentions a peer (or, in a
  question to your own agent, a person in your organization) and `#`
  links an issue. The chat composer's hint is in its **?** popover, not under the box, and
  so is Plan mode's. In the plan editor's **Text** view (under the plan), the hint says
  that it is colored as you type, that **Ctrl+Space** suggests what goes where
  the cursor is, with what it means, and that `@`, `#` and `key=` (like `verify=`)
  suggest what to type. The hints are muted text readable in the light and dark themes
  (WCAG AA), and screen readers read them with their box. The same
  boxes have the Markdown shortcuts (Cmd on a Mac): **Ctrl+B** and **Ctrl+I** wrap the
  selection in `**` and `*` (again to unwrap), **Ctrl+K** makes it a link with its address
  selected to type over, and pasting a web address over selected text makes the text a
  link to it. Undo takes each back. A knowledge topic's text box, in **New topic** and
  **Edit**, has the same preview and shortcuts, and **Knowledge** shows topics with the same
  renderer.
- **Light, dark or System** theme (follows the OS live; the choice is remembered). Keyboard
  accessible, screen-reader labelled, WCAG AA contrast in both themes, works on phone-sized
  windows, honours reduced motion. From 1180 px wide down the page scrolls instead of
  squeezing the composer, while the conversation and its composer stay in view. On phones
  the feed scrolls in itself and the composer is shorter, so both fit the first screen.
  Friction follows recoverability: what can be undone (clearing finished tasks, removing a
  handler, deleting a conversation) runs at once, with a timed **Undo** on the row or card it
  changed; anything that can't be undone, or leads to a merge, asks first, in the page, saying
  what is lost and what stays. [The UX guidelines](ux-guidelines.md#audit-of-confirmdialog-callers)
  list each action's tier. While a button's request runs it is `aria-disabled` and says so
  (*Saving…*), keeps its focus and ignores a second click, and a form that isn't complete yet
  keeps its main button enabled and shows what is missing.
- **Your layout**: the peers pane (left) and the tasks pane (right) each have a head with
  their counts ("3 online", "1 running"), a **Maximize** button and a collapse button.
  Collapsed, a pane is a slim rail with its title and counts, and the conversation takes the
  room; the same button expands it. While anything needs you, the collapsed tasks pane's head
  also shows how many (*2 need you*), a button that expands the pane at the Needs you strip
  (#3142). **Maximize** makes a pane fill the page (the conversation
  has one too, above the feed); press it again to show every pane. Maximized, the peers pane
  uses the page's width: its machines stand side by side, each a column with its agents, and
  their last hour's charts are as wide as their column. Drag the border between
  two panes to resize them, or focus it (Tab) and use the arrow keys (Shift for bigger
  steps, Home and End for the smallest and largest). Each card in a pane collapses to its
  heading with the chevron beside it. In a narrow pane a card's buttons, notes and count
  move onto a line under its heading, aligned to the right, instead of running over it; a
  button's label never breaks. Under the feed, **Composer** hides the composer (where
  you write for **Chat**, **Run task**, **Plan** and **Lead**) so the feed grows, and the
  border above it resizes the split between the feed and the composer the same way;
  double-clicking it (or Enter on it) returns the composer to its default height, which
  is what it needs and usually at most 40% of the main pane. The
  layout is kept in this browser; **Reset layout** in the header returns every pane, card
  and the composer to the default. On phones the panes
  are tabs (**Conversation**, **Tasks**, **Peers**; arrow keys move between them). What you
  can't see isn't drawn: Tasks, the connected peers and Settings' lists (the allowlist, squads,
  projects, digital workers and held pull requests) wait while their pane or card is
  collapsed, on another tab, or under Settings or Get started, and are drawn once, with the
  latest, as they show again; the counts on a pane's head and rail change all the same.
  Timers and counts change in place: how long a task has run, or its check has gone on, ticks
  each second, and a peer's load badge follows its tasks, without drawing the card again (issue
  [#2332](https://github.com/mcbelton/proofkin/issues/2332)).
- **Compact peer cards**: under **Connected peers** a card shows the peer's name, how busy
  it is, its Proofkin version and whether it's older than this boss. A warning names each
  shared folder where the worker's rustc is behind the version CI last used or the version
  pinned in `rust-toolchain.toml`. **Details** opens the
  rest: its endpoint id, providers, whether its machine is company-managed (found on the
  machine or set by its owner) and its Dev Box, its machine, upgrade hints and its buttons
  (**Availability**, **Pause**, **Machine limits…**, **Upgrade**). It stays open as the list
  updates.
- <a id="peers-list-and-rust-toolchains"></a>**A worker behind CI's Rust** (#3935): a peer
  card warns when the worker's `rustc` is behind the release CI last used for one of its
  repositories, or behind the repository's `rust-toolchain.toml`, with the versions. The
  worker's owner can turn installs on or off in **Settings › This agent › CI's Rust
  toolchain** or with `proofkin machine install-ci-rust on|off --profile worker`. It is off by default
  ([CI's Rust toolchain](ci-fix-logs.md#cis-rust-toolchain-3935)). `proofkin doctor` warns
  on the same worker ([doctor](commands.md#doctor-and-rust-toolchains)).
- <a id="peers-list-and-tools"></a>**The tools a model's shell needs**
  ([#4895](https://github.com/mcbelton/proofkin/issues/4895)): a peer's **Details**, and a
  connected digital worker's row in Settings, list the tools the peer reports, a line each:
  **OK** with its version, its size when Proofkin brought it, and, while an older copy of
  Proofkin's serves, that a newer one is being brought or why it couldn't be; **Being brought** while
  Proofkin brings it, with its size once it is there and until its check in the sandbox ends; or
  **MISS** with why, why Proofkin couldn't bring it if it tried, and the command or the sentence
  that helps on its machine. A peer that reports PowerShell 7 as missing takes no Copilot steps
  with a shell: its row says so, and why, without opening **Details**, unless only the check in
  the sandbox got no answer, which refuses nothing. **Auto** prefers another peer for such a task.
  A peer that doesn't share its machine's readings lists PowerShell 7 alone, and one that sends no
  report, such as one on an older release, shows no list. **Settings › This agent › Tools for
  models' shell** (`bring_tools`, on by default) lets
  Proofkin download its own copy of PowerShell 7, Node.js or Python on Windows when the machine lacks
  one ([the setting](settings.md#bringing-the-tools-a-models-shell-needs-bring_tools)).
- **Settings**: the gear in the header (or the address `#settings`) opens the Settings page,
  which holds all of the agent's configuration. The main page keeps the peers, the feed, the
  composer and the tasks. The first visit to Settings builds its sections, including when
  you follow a link straight to one. They stay on the page for later visits.
  Its sections are **This agent** (name and identity, your name,
  the ticket, pause, keep awake, limits, upgrades, **CI's Rust toolchain**, **Tools for models'
  shell** ([PowerShell 7, Node.js and Python on Windows](install.md#the-tools-a-models-shell-needs-on-windows)),
  automatic resume and delegation), **Peers
  and allowlist**
  (with squads), **Shared folders and checks** (each folder's task limit and pull requests,
  the pull request checks set with `proofkin share pull-requests`, and **Where CI's checks
  run**, the menu that was next to **Tasks**), **Models and
  providers** (with **Drafting plans**, below), **GitHub and the tracker** (with how pull requests merge, automatic releases and
  [projects](plans.md#projects-an-app-of-several-repositories)), **Work IQ and
  notices**, **Stand-in**, **Digital workers and the factory**, **Remote access** (the hosts
  the UI answers at, GitHub sign-in), **Tools and MCP servers** (with Connect other agents), **Chat**
  and **Data and retention**. Each section links to its own address, such as
  `#settings/github` or `#settings/workiq`, which you can bookmark or share with your other
  tabs. The cards this page names (the GitHub card, the Tracker card, the Work IQ card,
  the Stand-in card and the others) are now in these sections. They keep their controls and
  dialogs, which save through the same API as before. Each setting shows its name, its
  current value and a line on what it does.
  Under **GitHub and the tracker → Automatic releases**, choose **Edit releases** to read
  a linked GitHub repository's settings. Turn releases on or off and choose one trigger:
  after a number of merged items, after a set finishes, as soon as a P0 or P1 merges, or
  on a plan schedule in the boss's local time. **Save release settings** asks before
  allowing automatic releases and leaves the required workflows unchanged.
  Under **Models and providers → Drafting plans**, set the default model and reasoning
  for [drafting a plan](plans.md#drafting-a-plan-with-a-model). **Model** lists the models of
  the provider drafts run on: the first your profile is signed in to of Copilot, Claude and
  Codex. A draft on another takes that provider's default model. Reasoning is **high**
  unless you change it. They apply to every draft that names no model or reasoning, the
  backlog's and the Lead's included. They are kept in the profile's settings, apart from the
  agent's default for tasks, which stays as it is.
  **Search settings** filters them by name or by
  word (*budget*, *retention*, *pull request checks*) and says how many match. Escape clears
  the search, and so does choosing a section. A value you can override (Where CI's checks run
  and each folder's, an allowlist entry's grants, an Inbox handler's policies) says where it
  comes from: **Default:** and its value, **Set for this** repository, peer, folder, handler
  or agent, with what its **Reset** gives it and a **Modified** badge when it differs, or
  **Inherited from** the setting above it. **Modified only**, under the search, shows just the
  settings with a modified value (#2622; test
  `settings_say_where_each_value_comes_from_reset_each_one_and_filter_the_modified`). Where the main page needs a setting, it links
  to that setting: **Set up GitHub** in Lead when no folder has a repository yet, **Add a
  peer** and **Peers and allowlist settings** under Connected peers, **Plugins & tools**
  under Skills, and **Failed runs resume on their own** and **Your sign-offs** under
  Schedules, which say each setting's value now. The page follows
  [the UX guidelines](ux-guidelines.md). The sections are a list of links with the
  current one marked (`aria-current`). Opening a section moves focus to its heading. **Back to
  the conversation**, or the browser's Back, returns it to the main page's link that opened
  Settings, such as one under Schedules, or else to the gear. The search reports its results in a
  live status, and the colors meet WCAG AA in both themes. Tests:
  `the_settings_page_sections_show_their_settings_and_save_through_the_same_api`,
  `settings_deep_links_open_their_section_and_search_finds_a_setting` and
  `the_main_page_has_no_configuration_cards_and_its_links_open_their_settings`
  (tests/settings.test.cjs, through tests/ui.rs).

The UI follows the written [UX design guidelines](ux-guidelines.md) (principles,
layout, tokens, components, states, forms, microcopy, accessibility and a definition of
done for UI changes).

Security: the UI listens on `127.0.0.1` only (in the [container image](#host-on-a-vps-container-image),
on the address `--ui-listen` names, where only requests from the container itself count as
this computer's). Each run creates a new random link token in
its `#t=` fragment, which is not sent in the URL of the page request. The page removes
it from the address bar and exchanges it for a session in the tab's session storage.
API calls without the current link token or a live session get `401`. The link is kept in
the profile's `ui-link` file, next to `ui-port`, readable only by the profile's user (0600
on Unix). It is not logged or printed to redirected startup output. The agent removes
`ui-link` on normal shutdown; if a crash leaves it behind, `proofkin open` checks the
link with the agent before opening or printing it. Requests whose `Host` isn't
`127.0.0.1`/`localhost`, or a host you allowed with `proofkin ui hosts add`, are refused
with `403 forbidden host` (DNS-rebinding defense). At an allowed host a tab signs in with
GitHub instead of the link (see below). Pages use a strict
Content-Security-Policy and render peer text as text, never HTML.
Press Ctrl+C in the terminal to stop the agent.

Transfer: every text response, API JSON and the page's scripts and styles, comes compressed
with brotli, or gzip when the browser accepts only gzip, when it is at least 1 KiB
([#3183](https://github.com/mcbelton/proofkin/issues/3183)). Each script and style built into
the binary is compressed once, the first time a tab asks for it, and kept until the agent
stops. Live updates (event streams) and images go as they are. This matters most through a
[Dev Tunnel](#reach-the-web-ui-through-a-dev-tunnel), remote access or a phone.

Caching: the page asks for its scripts and styles by the agent's version (`?v=<version>`), and
the browser keeps those for good (`immutable`), so a repeat visit downloads none of them. The
page itself is checked again on every visit (`no-cache`), so after an upgrade the new page,
which names the new version, loads the new scripts at once. The page and every API answer in
JSON carry an `ETag`. When nothing changed since the browser's copy, the agent answers
`304 Not Modified` without sending the body again. API answers are kept only by the browser,
never by a proxy, and are always checked again before use.

## Slow endpoints answer from their last state

A few API endpoints need slow work: a CLI such as `devtunnel`, a network check or a scan of
files. These answer from the state the agent last worked out, at once, so they and the
requests beside them never wait for the slow work (#3180):

| Endpoint | What it answers from |
| --- | --- |
| `GET /api/tunnel` | What `devtunnel user show` said last; `?refresh=1` asks the CLI at once. Until the CLI first answers, `ready` is `"checking"` |
| `GET /api/tracker` | The tracker's state, as last worked out |
| `GET /api/ops` | The operations view, as last worked out |
| `GET /api/github` | The GitHub state, as last worked out |
| `GET /api/repo-accounts` | The last [repository accounts](repository-accounts.md), tracker mappings and GitHub event subscriptions; `?refresh=1` starts a new read |
| `GET /api/start` | Get started's steps, as last worked out |
| `GET /api/state` | The page snapshot, including task summaries, peer listings, feed, approvals and run links |
| `GET /api/skills` | Skills with their sharing scopes and agent definitions |
| `PATCH /api/workers/{name}` | Changes a digital worker's role, providers, folders, Work IQ use, MCP servers, skills, memory or start with its owner, all that is asked or nothing ([what it takes and refuses](accounts-and-profiles.md)) |
| `GET /api/workers` | Digital workers, sign-ins (Work IQ's too) and folders with the MCP servers and tools each offers. Only the New worker and Edit… dialogs add `?accounts=true`, which waits up to 20 seconds for a refresh and looks up current GitHub CLI accounts when needed. Each worker has its role, providers, models, folders (`folder_shares` also has each one's path and whether its owner shares it), MCP servers by folder with their tools (never their commands or secrets) and what of them its owner's folders don't offer now, skills (and those its owner deleted or made private since), Work IQ use, memory, squads, data folder and, for a factory agent's worker, the agent and release it runs. A folder the worker shares that you don't is listed too |
| `DELETE /api/workers/{name}/folders/{folder}` | Takes a folder its owner doesn't share off one digital worker; its files stay ([what it refuses](accounts-and-profiles.md)) |

After authentication, `GET /api/state` and `GET /api/skills` serve published snapshots
without waiting for a lock or a peer, even while plans run (#3688). The exceptions:
`GET /api/state` and `GET /api/skills` can wait for changes their snapshots don't show
yet (both below). Session
authentication still checks the signed-in devices file so revocation takes effect at once.
The [performance check](#the-performance-check) includes authentication in the 100 ms
budget for every API request during load.

Each answer in the table keeps every field it had, and adds two:

- `state_at_ms`: when the state was worked out, in milliseconds since the epoch. It is `null`
  before the first refresh has ended: the answer then says there is no state yet, and doesn't
  wait for one. It still has every field, empty: `GET /api/ops` has no monitors, incidents,
  checks, people, knowledge or runs (counts of 0), and `GET /api/start` doesn't show, with no
  steps or accounts, empty facts and the scopes it needs.
- `state_refreshing`: `true` while a refresh runs, or is due for a change the answer doesn't
  show yet.

The agent prepares the first page, skills and worker snapshots before advertising the UI link
([#3688](https://github.com/mcbelton/proofkin/issues/3688)). A read after five seconds starts
a background refresh for the page and workers, but not for skills. `?refresh=1` starts
a refresh for any of the three. Tool and factory changes refresh skills, and
worker, peer, sign-in or folder changes refresh workers. Live events refresh the page
snapshot, at least 250 ms after its last refresh ended, while a page's stream is open or for
a minute after a read of `GET /api/state`. Otherwise an event only marks the snapshot stale,
and the next read starts the refresh. A read of `GET /api/state` shows every change
published before it: when the snapshot doesn't yet, the read waits for the refresh that does,
for up to five seconds. The read also checks the few files the shared folders' entries come
from, such as whether a linked repository has a CI workflow, and the saved peer settings,
which commands such as `proofkin peers ignore` change, and waits the same way when they
changed. If that refresh takes longer, such as while a slow peer holds it up,
the read answers from the last snapshot with `state_refreshing: true`.
`GET /api/state` also reports whether a refresh was running or due at the first cache
lookup (`state_refresh_in_flight`) and the total time this request spent waiting for
refreshes (`state_refresh_wait_ms`). A refresh for age alone doesn't make the read wait.
These fields describe the read, not the shared snapshot.
An edit that publishes changes gives the snapshots up to a second to catch up.
`GET /api/skills` checks the modification times and sizes of the folders and files the
listing depends on, including sharing scopes, agents, the active releases of factory
agents, and plugins. Unless they changed,
it reuses the listing without scanning folders or reading file contents. If they changed,
it waits up to five seconds for the updated listing. If one was modified within two seconds
of the scan, the first read at least two seconds after the scan scans once more: on a
filesystem with coarse times, a later edit of the same size could have kept the same time.
Opening **Skills** or **Plugins & tools**
reads the list again, so a skill saved from a terminal shows without a page reload.
Other reads don't wait, except those of a digital worker's New worker and Edit… dialogs.
The page's `seq`, task changes and `ETag` refer to the same snapshot, even during a
refresh. Its version doesn't advance just because a refresh checked the same data again.
If a refresh finds a change without a live event, it notifies open pages: the `state`
`collection` event lists the tasks that changed in `changes`, and in `parts` the other fields
of `GET /api/state` whose shown content did, such as `peers`, `me`, `approvals` or `releases`
(#5173). `parts` is empty when only tasks changed. An agent from before `parts` leaves it out:
any field may have changed then. A change to nothing the page shows sends no notice. A page keeps
newer live updates when a cached reply arrives late, and reads the state again, up to six
times with growing waits, until the reply is as new as those updates. After the sixth it stops
until a later read catches up. A hidden tab doesn't read: it makes the read that came due once
it shows.

The refresh runs in the background, on a blocking thread, never on the server's async workers,
and only one at a time per endpoint. It starts when the state has gone stale while a page asks
for it, and on a change the agent knows of: it runs again after the one that is running
if the change came during it. A state that an action worked out, such as Set up or Start on
the Remote access card, replaces an older refresh's. A refresh of `GET /api/ops`,
`GET /api/start`, `GET /api/tracker` or `GET /api/repo-accounts` that fails doesn't replace
the last successful state: the agent logs the failure, answers from that state with its time,
and the next request tries again. An action that changes the tracker or GitHub state, such as
linking a tracker or deleting a task branch, waits for a refresh that began after its change
instead of running one beside it, for up to 20 seconds. If the refresh takes longer, such as
when `gh` hangs, the action answers with the state as it is. When a refresh changes the
state, open pages get an event. They load the new state unless the event already carries it.
While the page is shown, it also asks for GitHub
and Tracker every 5 minutes, for repository accounts while their section shows, and for
Remote access while its section or Get started shows. The page catches up after missed
events when the live stream opens again. The health panel
(`GET /api/ops`) and the machine invites load on their own events, and every 5 minutes only
while their card shows ([#3181](https://github.com/mcbelton/proofkin/issues/3181)).
`proofkin ui tunnel status` asks the CLI at once (`?refresh=1`) and waits, up to a minute, for
that answer.

Only the **Get started** page asks `GET /api/start`. It asks when a peer joins, a sign-in
completes or a folder is linked, and otherwise at most every 30 seconds while the page is
shown. Changing views (each `#settings/...` page, for example) doesn't ask for it.

`GET /api/repo-accounts` keeps the fields described in
[Repository accounts](repository-accounts.md) and answers within 100 ms from the state last
worked out, never blocking the server while a slow refresh runs. The account checks run
in the background. The `repo-accounts` event carries the changed snapshot, so even the
first visit needs no second request when the checks finish.

## The Inbox page

([#3523](https://github.com/mcbelton/proofkin/issues/3523).) The [Inbox](inbox.md) has a page
of its own, like **Settings**, and is no longer a section of the **Tasks** pane.

- **Addresses.** `#inbox` opens it, and `#inbox/<request id>` opens one request in its
  reading pane, opening the fold it is in (Snoozed, Ignored or Archived) if it is in one. Reach
  it from the pane tabs, from the **Tasks** pane's head, or from **Needs
  you**, where a request's link goes to its address. Both addresses work at any width.
- **Layout.** On a wide screen the list sits beside the reading pane. On a phone, one shows at
  a time: a request opens over the list, and going back returns to the list where it was.
- **Keyboard.** As the Inbox's always was: one tab stop in the list, **Up** and **Down**
  between rows and groups, **Home** and **End**, **Enter** to open a row and move focus into
  the reading pane, and **Escape** to go back to the row. These keys work only while focus is
  in the list (see [The Inbox page](inbox.md#the-inbox-page) and
  [Keyboard](inbox.md#keyboard)).
- **What it holds.** The toolbar (**Source**, **State**, **Sort**, **More filters** and
  **Clear**), the find and chips, the bulk bar, the folds (**Ignored**, done elsewhere,
  snoozed and **Archived**) and **How often triage was right**. **Archive**, **Unarchive**,
  **Delete** with its inline **Undo**, and **Delete all** are described under
  [Archiving and deleting requests](inbox.md#archiving-and-deleting-requests).
  **Settings › Inbox** keeps the Inbox's settings.
- **The Tasks pane's one line.** The pane keeps one line for the Inbox: how many requests wait
  for you, and **Open the Inbox**. When the Inbox is off, the line says so, shows its last
  check if known and links to [where to turn it on](inbox.md#turn-it-on). It uses the agent's
  counts, not the Inbox's list. **Needs you** still lists each request whose action waits
  for your sign-off or a practice draft's grade.
- **Reading.** The page reads the Inbox only while it shows, a page of row summaries at a time
  ([The page reads only what shows](#the-page-reads-only-what-shows)).

## Plan settings in one read

([#3536](https://github.com/mcbelton/proofkin/issues/3536).) Settings used to read each plan
setting from its own endpoint, 14 requests for one screen. `GET /api/plans/settings` answers
them all at once. Its keys are the settings' names, and each value is exactly the body of the
setting's own `GET`:

| Key | Same as |
| --- | --- |
| `upgrade-peers` | `GET /api/plans/upgrade-peers` |
| `install-releases` | `GET /api/plans/install-releases` |
| `keep-awake` | `GET /api/plans/keep-awake` |
| `auto-resume` | `GET /api/plans/auto-resume` |
| `fix-main-first` | `GET /api/plans/fix-main-first` |
| `work-off` | `GET /api/plans/work-off` |
| `install-ci-rust` | `GET /api/plans/install-ci-rust` (`{"enabled": false}` by default; `PUT` the same shape to change it) |
| `bring-tools` | `GET /api/plans/bring-tools` (`{"enabled": true}` by default; `PUT` the same shape to change it, for the agent's next start) |
| `auto-limits` | `GET /api/plans/auto-limits` |
| `delegate` | `GET /api/plans/delegate` |
| `delegate-knowledge` | `GET /api/plans/delegate-knowledge` |
| `merge` | `GET /api/plans/merge` |
| `merge-queue` | `GET /api/plans/merge-queue` |
| `cancel-ci-on-conflict` | `GET /api/plans/cancel-ci-on-conflict` |
| `checks` | `GET /api/plans/checks` |
| `limits` | `GET /api/limits` |

Like the page's other collections, the answer carries an `ETag`. A request that sends it
back in `If-None-Match` while no setting has changed gets `304 Not Modified` without a body,
and a change to any one of them gives a new `ETag`.

Scripts and the CLI can still use the individual endpoints. Settings saves each plan setting
with `PUT` on its own endpoint and saves limits with `POST /api/limits`. The next combined
read reflects the change.

## Settings history

Proofkin keeps a history of each change to an [Inbox](inbox.md#inbox) handler's policies (its actions
with their policies, and when `auto` acts), a [stand-in](stand-in.md#stand-in) setting or its
instructions (including each place's brief), what an allowlisted peer may do
([#2622](https://github.com/mcbelton/proofkin/issues/2622)), the chat memory model and size
limit (`chat.memory_model` and `chat.memory_chars`, [#3683](https://github.com/mcbelton/proofkin/issues/3683)),
and a repository's [messages to code owners](work-iq.md#messages-to-code-owners)
(`approval_messages.HOST/SLUG.NAME`, [#4783](https://github.com/mcbelton/proofkin/issues/4783))
with [who a code owner is](work-iq.md#who-a-code-owner-is) (`approval_people.HOST/LOGIN`, which
isn't restored: removing a person deletes their address here too).
Each change says who made it (you, a peer by its name, or Proofkin itself), when, from where (the
web UI, the CLI, a peer or automatic), and the value before and after. Each setting keeps its
last 20 changes, with no
time limit: the 21st drops the oldest, and none is dropped for its age. A save that changes
none of these values, such as the agent noting a
peer's operating system or holding a peer until it proves its GitHub account again, isn't a
change. The history is in the profile's `settings-history.json`, an owner-only file that
isn't sent to peers or a model.

**Restore previous value** sets a setting back to the value it had before a change, only
while the setting still holds the value that change set, so only its last change can be
restored. Otherwise it is refused, saying who changed it since and from where, and changes
nothing. A restore is checked as the same change made by hand is: an Inbox handler's
policies as Change… checks them, and a peer's grants as the allowlist's Change… does,
asking again to confirm what another person's peer gets as you. Messages to code owners are
restored only in a page open at this machine, and a restore with which they reach more (they turn
on, go to another channel or mention the whole one) asks first, after the checks the change by
hand makes. It is kept as a change of its own, which names the change it restored, so it can be
restored in turn. Restoring the
change that added a peer removes it from the allowlist. The change that added an Inbox
handler isn't restored (remove the handler instead), nor one that removed a peer (add it again
with an invite or ticket), nor a place's brief once the stand-in no longer listens there, nor a
change of the messages to code owners while their file can't be read. The other settings keep
their history and restores meanwhile.

The web UI's API: `GET /api/settings/history` lists each setting's changes, newest first,
each with whether it can be restored now and why not (`?setting=KEY` lists one setting's);
`POST /api/settings/history/restore` with `{"setting": KEY, "change": ID}` restores one and
answers that setting's history, or `409` with why it was refused (`404` for a change the
history no longer keeps). A restore with which messages to code owners reach more is first
answered `409` with `agree`, what it does in sentences, and is made only with exactly those as
`agreed` ([as a change is](work-iq.md#messages-to-code-owners)). Both answer only the owner's web
UI session, and the changes to who code owners are, which have their addresses, only in a page
open at this machine.

In **Settings**, the two chat memory cards, each Inbox handler's card, the stand-in's card, each
repository's messages to code owners and each allowlisted peer
say who changed them last, when and from where, such as "Changed by you yesterday, 09:00 ·
web UI". **History…** next to it lists that setting's kept changes, newest first, each with
the value before and after (for a group of values, one line per value that changed). A
change that still holds offers **Restore previous value**; any other says why it can't be
restored. Restoring asks first before it gives another person's peer a shell on this
machine, confirms as you when the agent asks, and shows a refusal in the dialog in the
agent's words, with the history read again.

## Chat conversations

Every conversation in **Chat** is kept, as [lead sessions](lead-sessions.md#develop-lead-sessions) are
([#1744](https://github.com/mcbelton/proofkin/issues/1744)): each **Ask an agent**
conversation, whoever answers it (this agent, a peer's agent, Microsoft 365 Copilot or one of
your organization's Work IQ agents), and each private chat with peers. The activity feed
(**All Peers**) isn't one of them.

- **Where they are kept**: in the profile's `chats` folder, a folder per conversation,
  readable only by the profile's user (0600 files, in 0700 folders on Unix), under the
  folder's lock, as lead sessions are
  ([#2064](https://github.com/mcbelton/proofkin/issues/2064)). Its title, who answers and its
  state are in `meta.json`, written atomically and only when they change; its messages are
  in `turns.jsonl`, one line each, appended and never rewritten. Each line holds the
  message's id, its place, who wrote it, when, its text, labels and an estimate of its
  tokens, with a SHA-256 checksum: a last line cut short by a crash is dropped when the
  conversation is read, and cut off before the next message is added. A conversation kept
  before as one `<id>.json` file is read as it is, and moves to its own folder with its
  first new message, its messages keeping their ids. Each ask also appends its answer's
  receipt to the folder's `receipts.jsonl`: what the question's context used and withheld, by
  message ids, never their text (see
  [Receipts](chat-context.md#receipts)). Secrets are redacted before a
  conversation is written. It keeps each question with its answer (with the model that gave
  it, or Microsoft 365's citations) or why none came, and each private message with who
  wrote it and when. The [images and attachments](#attachments-in-a-message) sent with a
  question are kept beside
  it, owner-only, in `chats/images/<conversation>`. The profile's search index of the
  conversations, `chats/index.db`, is beside them, owner-only too: it follows their turn logs
  and is made anew from them when it is missing or corrupt (see
  [The chats' search index](chat-index.md)).
- **The list**: **Conversations**, beside the feed (above it when the window is narrow),
  with **New conversation** at the top. Pinned conversations come first, then the latest
  active. Each shows its title, who answers ("With this agent", "With Microsoft 365 Copilot
  (Work IQ)", "Private with bob") and when it was last active, and whether it is
  **Pinned**, **Archived** or **Answering** (an answer is coming in it), or holds
  **Microsoft 365** content.
- **Titles**: until its first answer, a conversation is titled by your first message, cut
  short. Its first answer titles it on this agent, without asking any model or peer: the
  first line of your question (of the answer, when the question has fewer than three words),
  cut at a word to at most 60 characters. A private chat is titled by the first reply from
  someone else. A title you gave it is kept.
- **Opening one** shows its latest 50 messages, after a reload or a restart of the agent too,
  and what you send next goes on in it. Scrolling up near its top, or **Show earlier
  messages** above them, reads the 50 before, until its start, keeping your place
  ([#2064](https://github.com/mcbelton/proofkin/issues/2064)). A conversation continued from
  another past its size limit starts with **Continued from "…"**, a link that opens the one it
  continues. An Ask an agent conversation asks the responder that answered it
  last when that one can answer now; otherwise the line under the box says so, and you
  choose another. A question the agent stopped before it was answered says how it ended
  (cancelled or failed). The agent starting again isn't activity: that conversation keeps
  its place in the list, and the retention still counts from its last activity. After a
  reload, **Ask an agent** shows the conversation whose answer is still coming, with its
  question running. **New conversation** starts another Ask an agent conversation with your
  next question; the one you were in stays in the list. A private message goes on in the
  latest conversation with the same members.

What you can do with them:

- **Rename** edits the title in place: **Save title** (or Enter) saves it, **Cancel** (or
  Escape) leaves it. A title is one line of at most 80 characters; one the agent refuses says
  why under it, keeping what you typed.
- **Pin** keeps a conversation at the top: it is never archived to make room, nor deleted by
  the retention. **Unpin** undoes it.
- **Search conversations** finds the conversations, archived ones too, whose messages have
  every word you type, in any order, each as the start of a word, whatever their case, or whose
  title does, once you pause typing (or press Enter): each says whether its title has them and
  how many of its messages do, with the latest one's words around them. Clear the box to see
  the list again. It reads the profile's search index, `chats/index.db`, which follows the
  conversations as they change and is made anew from them when it is missing or corrupt (see
  [The chats' search index](chat-index.md)).
- **Archive** moves a conversation to the archive, not while an answer is coming in it.
  **Show archived conversations** lists them. An archived conversation can be read, renamed,
  found and deleted; to ask or write in it, **Restore** it. A new private message with the
  same members, yours or theirs, brings an archived private chat back.
- **Delete** removes a conversation at once, with an **Undo** above the list for ten
  minutes. Deleting one whose answer is coming asks first, and stops that question. Its
  tasks stay under **Tasks**. After ten minutes it is purged: removed from the disk with its
  images, whether you open the page again or not (as soon as the agent starts, if its ten
  minutes ended while the agent was stopped).

**How many are kept**: the list says it. An agent keeps 50 conversations at hand. Starting
one more archives the least recently active one instead of dropping it, unless it is pinned
or an answer is coming in it; if every one is, a new conversation is refused until you unpin,
archive or delete one. It keeps up to 1,000 archived ones; past that, a conversation that
would archive another is refused. No conversation is full: each message is cut at 40,000
characters, and past 5,000 messages or 20 MB, a new question or private message goes on in a
new conversation that says which one it continues (`continued_from`), as the old one says
where it went on (`continued_in`). The answer to a question asked before that stays with its
question. A conversation is read a page at a time, its latest 50 messages first
(`GET /api/chat/conversations/{id}?before=<seq>` gives the 50 before a message), so a long one
opens as fast as a short one.

**A question is asked once** ([#2064](https://github.com/mcbelton/proofkin/issues/2064)).
Each message has an id, a ULID; `POST /api/chat/ask` takes a question's own (`question_id`)
and makes one when it has none. A question sent again with its id, as by a retry or a second
tab, after a restart of the agent too, is refused (409) and never asked twice: as being sent
while it is, then as sent already, naming the `conversation` that keeps it (one that continues
it past its size limit too) and its `task`. The page gives each question its id when you send
it, and sends the same one when you send the same question to the same responder again after a
send failed: one the agent had kept after all shows once, in its conversation, and the box
clears. **Try again**, and the same words to another responder, ask with a new id.

**Retention**, off by default: conversations stay until you delete them. In
**Settings › Data and retention**, **Chat conversation retention** can keep them
**For a number of days**, from 1 to 3,650. A conversation is then deleted once it has been
archived or untouched that long, unless it is pinned or an answer is coming in it; for one
you restored, or brought back with **Undo**, the days count from then. Before you save, the
form says how many conversations it would delete now, and asks first when it would delete
any. The retention runs when you save it, when the agent starts, and hourly while it is set.
Whatever it deletes can be brought back for ten minutes (what saving it deletes, with
**Undo** in the list), then is purged with its images. The setting is kept in the profile's
`chats/settings.json`.

**What a question carries** of its conversation
([#2064](https://github.com/mcbelton/proofkin/issues/2064); [What a question carries of its
conversation](chat-context.md) has the details). No responder gets a conversation whole:

- **Each message has its audience.** Whether a responder may see an earlier turn, a question
  with the answer it got, is decided for that turn, never by what else the conversation holds:
  Microsoft 365 Copilot or a Work IQ agent gets the turns it answered there for your Work IQ
  account, a peer's agent the turns it answered (unless you turned that off for it), and this
  agent's model every turn its label policy allows (see what each one gets, below). A question
  that got no answer, or only word of why none came, goes to no one, and nor do the images and
  attachments sent with earlier questions.
- **The budget** is the responder's model window, as its models list gives it for the model
  the question runs on, less 8,000 tokens for the answer and 4,000 for the runner's
  instructions; 8,000 tokens when the window isn't known, as Microsoft 365's isn't. It is
  never more than your limit: 32,000 tokens unless you set another under
  **Settings › Data and retention › Chat context limit**, from 1,000 to 1,000,000 tokens (kept
  as `context_tokens` in `chats/settings.json`). The documents, topics and links attached to
  the question go in the same prompt and keep their room: the budget is less what they take.
  Each turn counts as its messages' token estimates, kept with them in the turn log.
- **When the context is full**, it goes down a ladder. Every turn the responder may see fits:
  all go whole. Else the oldest are left out for room, and the latest that fit go whole. Else
  not even the latest fits whole, and its answer is cut, ending with `…`. Else the question
  goes alone. The context has places for pinned items, a summary of older turns and excerpts,
  before the latest turns: the working memory fills the first two, and recall the excerpts
  (both below).
- **Context notes** after the earlier turns tell the responder which turns were left out, cut
  or withheld, and to ask for one it needs by its number ("Turns 1 to 9 were left out for room:
  only the latest 2 are given whole. If the new question needs one, ask for it by its
  number."). When turns were withheld from it, the notes say so and why, so it asks for what it
  needs rather than saying there is nothing before.
- **Receipts**: each ask appends its answer's receipt, a JSON line, to the conversation's
  `receipts.jsonl`, which nothing rewrites: the budget and what set it (the window,
  the fallback or your limit), about how many tokens its context, its question and its
  attachments took, how far down the ladder it went, and each earlier turn it used (with its
  tokens, and whether it was cut) or withheld, with why, by its messages' ids. A new
  conversation's first question has one too, with nothing used or withheld.
- **The Context chip** under each answer (and under word of why none came) says how many parts
  its context used and withheld ("Context: 1 used, 2 withheld", or "Context: question only").
  It is a button: it opens the answer's receipt under it, "What went with the question", in
  words; Escape, or the chip again, closes it. An answer asked before receipts were kept has
  no chip. The receipt names what went as the memory panel does, never by id:
  - a memory item by its words ("Fact: Alice owns the launch budget."), as a link to the turn it
    comes from; one the memory no longer holds as "an item the memory no longer holds";
  - a turn by its question, as a link that shows the turn in the conversation;
  - a message the conversation no longer holds as "a deleted message".

  A turn that went as part of the memory's sum says so ("as part of the memory's sum") and is
  listed once, not under both Used and Withheld. So is a turn of which only passages went,
  under Used, with why the rest stayed out. Each withheld entry says why, in words, as the
  receipt keeps it: its labels, another responder's Microsoft 365 content, or the budget ("no
  room was left for it in the budget"). The ids stay in the receipt's JSON and are not shown on
  the page.
- **Working memory** ([#2065](https://github.com/mcbelton/proofkin/issues/2065)):
  each conversation can keep typed items (goals, decisions, facts, open questions and more),
  each citing the messages it comes from, in `chats/<conversation>/memory.json`. An item the
  messages it cites don't support is dropped, and only your own messages can make an
  instruction. A question's context carries only the items whose cited messages its responder
  may all see, then the turns the memory doesn't cover yet, word for word. After each answer,
  a light model on this agent that you name in the chat settings (`memory_model`) updates it
  in the background, never on a peer and never sent a message its label policy forbids; each
  update's lag, time and rejections are recorded locally. It stays within its size limit,
  merging resolved items and dropping the least useful, never one you pinned or edited, and is
  rebuilt from the turn log every 50 turns (the latest 200 turns of a longer conversation),
  when you edit or delete a message, and when its file is missing or corrupt. With no light
  model named, nothing is updated. You see and change it on its panel (below). See
  [A conversation's working memory](chat-memory.md).

**Recall.** A follow-up's context also gets passages of earlier turns that bear on it, found in
the chats' search index from the question (its own words weighing most), the last turn and the
memory's entities ("turn that into a reply" finds the email it means), only of turns its
responder may see, each with its turn's number and as external content. A responder that runs
tools can read a turn whole with the `recall(turn)` tool. Name a local embedding model in the
chat settings (`embedding_model`) and recall also finds passages in other words, fusing its
ranking with bm25's. See [Recall](chat-index.md#recall) and
[Embeddings](chat-index.md#embeddings).

**What a conversation remembers** ([#2067](https://github.com/mcbelton/proofkin/issues/2067);
[Conversation memory](conversation-memory.md) has it in full, with the design as a whole):

- **The panel**: **What it remembers**, above an Ask an agent conversation, shows "What this
  conversation remembers" beside it (under it when the window is narrow), and hides it again.
  It starts hidden, and this browser keeps your choice. It lists the working memory's items,
  each with its kind, **Resolved**, **Pinned**, **Correction**, **Edited** or **Kept in …**
  where they apply, the Microsoft 365 labels of what it cites, and a link to each turn it comes
  from, which shows that turn in the conversation. It says how many characters of the limit
  they take and whether an update is running or behind, and, with no items, why (no light
  model named, nothing noted yet, all forgotten, or a memory that can't be read).
- **Choose a light model…** turns on memory updates for all Ask an agent conversations
  when you save a model and the sensitivity labels it may read. **General** and **unlabeled**
  start checked. An update normally asks that model one short question after an answer;
  checking items and rebuilding memory can take more. In **Settings › Chat** (`#settings/chat`),
  **Change…** edits the model and labels or the memory size limit. **Turn off** there or
  **Turn off for all chats** in the panel stops updates and keeps what was already remembered.
- **Edit** gives an item your words, on one line, secrets redacted, and its kind: it still
  cites the messages it cited, so it goes to the responders it went to, and no later update
  changes its words. **Pin** sends it with each question as a pinned item, to the responders
  that may see what it cites. An item you edited or pinned is never merged or dropped for room.
- **Forget** archives an item: no question takes it, it takes no room, and no update changes
  it or notes it again (not a rebuild, nor a correction you mark on its turn), until
  **Restore** (on the line that says it was forgotten, or under **Show forgotten items**)
  brings it back as it was. Forgetting and restoring each write an audit line, by ids.
  Its words stay in `memory.json` until you delete a message it cites, or the conversation.
- **Mark as correction**, under each answer while the panel shows, has the next update read
  that answer's turn again as a correction, so the light model updates or resolves the items
  it corrects, which then show **Correction**. **Answers you marked as corrections** lists
  them, with **Unmark**. With no light model named, a mark waits for one.
- **Keep this…** keeps an item in a knowledge topic you name, one of yours or a new one
  (**Private to you** if you say), or in **your decisions**, only when you press **Keep in
  topic** or **Keep as a decision**. The line it writes names the conversation and the
  messages the item cites by their ids, and an audit line says where it went. An item drawn
  from Microsoft 365 content carries its sensitivity labels into the topic, and is refused in
  your decisions, which carry no label, and in a topic shared beyond them.
- **Worth keeping**: a long conversation (20 turns or more, no answer coming in it) offers its
  corrections and procedures to keep. Offering them keeps nothing: you choose where each goes.
- **The evals**: an eval set of long synthetic conversations holds what a question carries to
  gates: in every test run, no context leaks what it must never hold and recall@3 is at least
  0.9; and a context is built in under 150 ms at p95, without embeddings, a gate CI runs on its
  own in a release build. See
  [The eval set](conversation-memory.md#the-eval-set), which says how to run it.

**Microsoft 365 content stays on your agent.** A conversation holds Microsoft 365 content once
Microsoft 365 Copilot, a Work IQ agent, or a digital worker marked
**uses Microsoft 365 (Work IQ)** has answered in it, and the list marks it so.

- No model or peer gets a conversation whole: a question goes to the responder you ask with
  only the earlier turns that responder may see, decided per message, the latest of them
  within its token budget ([#2064](https://github.com/mcbelton/proofkin/issues/2064), see
  [What a question carries of its conversation](chat-context.md)). You can read all of
  it. What each responder can see:
  - **Microsoft 365 Copilot or a Work IQ agent**: the turns it answered there for your Work IQ
    account, never another account's or another responder's (see
    [Asking Microsoft 365 in chat](work-iq.md#asking-microsoft-365-in-chat)).
  - **A peer's agent**: your earlier questions to it and its own answers, its own Microsoft 365
    answers among them, each answer marked as data: nothing it hasn't seen
    ([#2061](https://github.com/mcbelton/proofkin/issues/2061)). So does one asked in a
    conversation that holds Microsoft 365 content: an answer from a peer that uses Microsoft
    365 (Work IQ) goes back only to that peer.
  - **This agent's model**: every turn whose sensitivity labels its label policy allows,
    whoever answered it, Microsoft 365's among them; on your own agent that is every label. A
    turn with a label it may not get is withheld, and the context names the label.
  - None of them gets a question that got no answer, or only word of why none came, nor the
    images and attachments sent with earlier questions.
  - Asking a peer's agent or Microsoft 365, the turns another responder answered stay on your
    agent: Microsoft 365's, another peer's and this agent's model's. When some do, the
    question says so ("Earlier turns of this conversation were withheld: they hold Microsoft
    365 content from another responder."), so the responder asks for what it needs rather than
    saying there is nothing before.
  - Open **?** in the footer to see which applies, such as "Follow-ups include your latest turns
    with m365-reader that fit its context", "m365-reader gets only your question: the earlier
    turns came from Microsoft 365", or, asking this agent, "Follow-ups to This agent include
    this conversation's latest turns that fit its context, whoever answered them". To bring an
    answer along, **Quote in question** under it copies it into
    the question box as a quote, which you send as part of your question
    ([#3684](https://github.com/mcbelton/proofkin/issues/3684),
    [#3685](https://github.com/mcbelton/proofkin/issues/3685)):
    - **What it quotes.** The text you have selected inside that answer; with nothing selected,
      the whole answer. Pressing it again with that quote already in the box adds nothing: it
      moves the caret there. The box grows until the composer reaches its height limit,
      then scrolls to the caret after the quote, ready for your question.
    - **Links read short.** A quoted web link reads `[text][1]`, with its address on a
      reference line at the end of the quote (`[1]: https://…`), so the box isn't mostly address.
      The responder still gets the address, and **Preview** shows the quote as it will be read.
    - **A quote keeps where it came from.** Made this way, it remembers which message it came
      from and that message's sensitivity labels, or that it came from Microsoft 365 without
      label information. Editing around the quote or trimming part of it keeps its source;
      removing it forgets the source, and undo brings both back. Text you type or paste by hand
      has none. You can quote several parts of one answer per question, not parts of different
      answers; words already quoted from one answer aren't quoted again from another.
    - **A quote stays in its conversation.** Open another one, and a draft with a quote waits
      where you left it, for when you come back. A draft without one stays in the box.
    - **The line under the box** names the responder and the Microsoft 365 content, for
      example "Your question quotes Microsoft 365 content labeled Confidential: boss-eval
      gets it if allowed." Sending it to another person's peer asks once for confirmation,
      naming the peer and the labels. For This agent and your own peers, including digital
      workers, the line is enough.
    - **Confirmation doesn't override policy.** This agent checks the saved answer's labels,
      not labels supplied by the page. A Microsoft 365 quote can go to a responder that didn't
      answer it, if that responder's rules and the chat memory light model's label policy
      allow it.
      [A quote in a question](trust.md#a-quote-in-a-question) describes who can get it.
    - **Refusals send nothing.** The reason appears under the box. **Send without the quote**
      removes it and sends the rest of your question; if nothing else is in the box,
      **Remove the quote** just clears it. When your edits leave it unclear where the quote
      ends, there is no button: remove the quote yourself. If an accepted question carrying a
      Microsoft 365 quote fails or is stopped, quote the answer again instead of using
      **Try again**, which a question without a quote keeps.
  - **Follow-ups may carry this conversation's turns with it**, in a peer's **Change…** on the
    allowlist (`follow_ups` in `PUT /api/trust/{id}`), is on by default for every peer, your
    own and another person's alike. Turned off, that peer gets only your question, also after
    you add it again.
- To propose an answer's [next steps](work-iq.md#next-steps-from-an-answer), this agent's own model gets
  that answer and the question it answers, nothing else.
- **Receipts hold ids and token counts, never text**: the ids of an answer, its question, its
  task and the messages its context used or withheld; the tokens of the budget and of each
  part; how far down the ladder it went; and why each turn was withheld (for labels, the
  labels' names). They are kept beside the turn log, in the conversation's owner-only folder,
  go with it when it is archived, deleted or purged, and only your web UI session reads them.
  No model or peer gets one.
- **A working memory stays on your agent too**: it is made by a light model on this agent,
  never a peer or Work IQ, and a responder gets only its items whose cited messages it may all
  see. **Keep this** is the only way an item goes into your knowledge, and only on your click:
  into a knowledge topic, carrying the Microsoft 365 labels of what it cites, so it goes only
  to peers granted them, or into your decisions, which take no Microsoft 365 content.
- Nothing of a conversation goes to the activity feed, the shared-notes lookup, a run's
  evidence or GitHub; when you keep an item of its memory, the feed says only the item's id and
  the topic it went to. Its title is made on this agent.
- Secrets are redacted from its messages, its title and Microsoft 365's citations before it
  is written, as before the turn log: each message once, before its line is appended to
  `turns.jsonl`, so the earlier turns a question carries are the redacted ones. Each earlier
  answer goes as external content, marked with who gave it, after the rule for external
  content.
- Only your own web UI session reads them: without it the routes below answer 401, to an
  agent connected over MCP or A2A too, and no peer can list, read or search them. The page's
  live updates name a conversation by its id, never by what it says.
- Archiving, deleting and purging a conversation each write a line in the profile's
  `audit.jsonl` that names it by its id, and why when you didn't ask for it (archived to make
  room, deleted by the retention), never by its title or text. `proofkin audit` and the web
  UI's audit log say it in words:
  `Chat conversation 0f3a9c2b7d18e465 deleted by the retention setting`. Forgetting, restoring
  and keeping an item of its working memory each write a line too, naming the item and the
  conversation by their ids, and the topic it was kept in:
  `Item i3 of chat conversation 0f3a9c2b7d18e465's memory forgotten`. A Microsoft 365
  question is audited as `chat-ask` in `workiq-audit.jsonl` by its hash and length (see
  [Work IQ audit file and budgets](commands.md#work-iq-audit-file-and-budgets)). A change made from an
  answer's card is audited without its words (see
  [Next steps from an answer](work-iq.md#next-steps-from-an-answer)).
- An answer's next steps are kept with it, and can't be made any more once the conversation
  is archived or deleted.

The web UI's API has the routes, for the owner only, as Develop's are:

| Route | What it does |
| --- | --- |
| `GET /api/chat/conversations` | Lists the conversations at hand, the latest active first, each with its `title`, `named_by` (`message`, `answer` or `owner`), `with` (`{"kind": "ask", "target", "name"}` for the responder asked last, or `{"kind": "private", "members"}`), `created_ms`, `last_activity_ms`, `messages` (how many), `m365`, `pinned` and `answering`; with how conversations are kept (`kept`), your `settings` and the `limits`. |
| `GET /api/chat/archive` | Lists the archived ones, the latest active first, with `kept`. |
| `GET /api/chat/conversations/{id}` | Shows a conversation, at hand or archived, with `last_activity_ms`, `answering`, `continued_from` and `continued_in` where it has them, and a page of its `messages`: its latest 50, or with `?before=<seq>` the 50 before message `seq`; `more` says whether older ones are left, and `message_count` how many it has. Each message has its `id`, `seq`, `role` (`owner`, `answer` or `peer`), `text` and `at_ms` and, where they apply, `tokens`, `labels`, `context_labels` (a question's, of the earlier turns it was asked with), `by`, `task`, `ended` (`failed` or `cancelled`), `model`, `sources`, `withheld`, `account`, `images`, `edited_ms` or `deleted_ms` (when you edited or deleted it) and an answer's `receipt`; with its answers' next steps, `actions` and `proposing` (see [Next steps from an answer](work-iq.md#next-steps-from-an-answer), which has their routes). |
| `GET /api/chat/conversations/{id}/receipts/{answer}` | The receipt of the answer with id `answer`: `answer`, `question`, `task`, `at_ms`, `budget` (`tokens`, `window` when it is known, and `from`: `window`, `fallback` or `cap`), `tokens` (`context`, `question`, `attachments`), `rung`, `used` and `withheld`, with `shown`, which names what was used and withheld (see [Receipts](chat-context.md#receipts)). 404 when it has none, as an answer asked before receipts were kept. |
| `POST /api/chat/conversations/{id}/title` | Renames it: `{"title"}`, one line of at most 80 characters. |
| `POST /api/chat/conversations/{id}/pin` | Pins it, `{"pinned": true}`, or unpins it; 400 while it is archived. |
| `POST /api/chat/conversations/{id}/archive` | Archives it, `{"archived": true}` (400 while an answer is coming in it), or restores it, `{"archived": false}`; `archived` names a conversation archived to make room. |
| `DELETE /api/chat/conversations/{id}` | Stops the answer coming in it, if one is, and deletes it; the answer says how long it can be undone (`undo_ms`, `undo_until_ms`). |
| `POST /api/chat/conversations/{id}/undelete` | Brings it back where it was, within ten minutes (404 after); `archived` names a conversation archived to make room. |
| `POST /api/chat/conversations/{id}/messages/{message}` | Edits a question or private message of yours (by its id): `{"text"}`. It keeps its id and place, and the working memory is rebuilt from the turn log after ([details](chat-memory.md#editing-and-deleting-a-message)); 400 for an answer or an empty text. |
| `DELETE /api/chat/conversations/{id}/messages/{message}` | Deletes a message (by its id): its text, citations and images go, it keeps its place, and it goes in no question's context again; the working memory's items citing it go at once, and the memory is rebuilt after. |
| `POST /api/chat/conversations/{id}/messages/{message}/correction` | Marks an answer (by its id) as a correction, `{"correction": true}`, and queues an update of the working memory that reads its turn again as one; or unmarks it, `{"correction": false}` ([details](conversation-memory.md#corrections)). 400 for a message that isn't an answer of the conversation's turns, or one not marked. Answers the memory's panel, as below. |
| `GET /api/chat/conversations/{id}/memory` | What its working memory holds, for its panel ([details](conversation-memory.md#its-routes)): `state` (`kept`, `missing` or `corrupt`, with `why`), `revision`, `items` and `forgotten` (each item as `memory.json` keeps it, with `cites`, the messages it cites, each by its `id` with its `seq` and `role` when the conversation holds it; `labels`, the Microsoft 365 labels of what it cites; and `correction`), `corrections`, `chars` and `limit`, `behind` (`turns`, `ms`), `long`, `candidates` (each with `item`, `why`: `correction` or `procedure`, and `to`: `decisions` or `topic`), `updating` and `light_model`. Showing it changes nothing. |
| `POST /api/chat/conversations/{id}/memory/items/{item}` | Edits an item (by its id, as `i3`): `{"text"}`, with `kind` to change that too. Your words, on one line, secrets redacted, which no update changes after; 400 for an empty text, a forgotten item or one the memory doesn't have. Answers the panel. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/pin` | Pins it, `{"pinned": true}`, or unpins it. Answers the panel. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/forget` | Forgets it, `{"forgotten": true}`: no question takes it until you restore it as it was, `{"forgotten": false}`. Each writes an audit line naming the item and the conversation by their ids. Answers the panel. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/keep` | Keep this: in a knowledge topic, `{"to": "topic", "topic": "launch-notes"}`, with `scope` (`private`, `own`, `peers` with `peers` and `squads`, or `any`) to set its sharing, or in your decisions, `{"to": "decisions"}`. The line it writes names the conversation and the messages the item cites by their ids; the item records where it went, and an audit line says so by ids. 400 where it can't go ([details](conversation-memory.md#keep-this)). Answers the panel, with `kept` (`topic`, `at_ms`). |
| `GET /api/chat/conversations/{id}/messages/{m}/images/{n}` | Serves image `n` (from 0) of its message `m`. |
| `GET /api/chat/search?q=…` | Searches the titles and messages, at hand and archived, through the search index ([details](chat-index.md)): every word of `q`, each as the start of a word. `found`, the latest active first, at most 50 (`more` says whether there were more), each with `conversation`, `in_title`, `messages` (how many have the words) and `latest` (`at_ms`, `role` and `snippet`, its words around them). |
| `GET /api/chat/settings` | Shows your settings (`settings.retention_days`, `null` while it is off, `settings.context_tokens`, the chat context limit, left out while it is the default 32,000, `settings.memory_chars`, the working memory's limit in characters (default 2,000), `settings.memory_model`, the light model that updates the working memories (`null` while off), and `settings.embedding_model`, the local embedding model recall uses, left out while none is named), the `limits` (with `page`, `soft_messages`, `soft_bytes`, and the context limit's and the working memory limit's ranges), and `due`: how many conversations the retention would delete now (`?retention_days=N` for another number of days). |
| `POST /api/chat/settings` | Changes only the settings its body names: the retention, `{"retention_days": N}`, or off, `{"retention_days": null}`; the context limit, `{"context_tokens": N}`, from 1,000 to 1,000,000, or the default, `{"context_tokens": null}`; the working memory's limit, `{"memory_chars": N}`, from 500 to 20,000 characters, or the default, `{"memory_chars": null}`; the light model on this agent that updates the working memories, `{"memory_model": {"provider": "copilot", "model": "...", "labels": [...]}}` (`model` and `labels` optional), or none, `{"memory_model": null}` ([details](chat-memory.md#the-light-model)); the local embedding model recall fuses with bm25, `{"embedding_model": {"url": "http://127.0.0.1:11434/v1/embeddings", "model": "..."}}` (its URL on this machine), or none, `{"embedding_model": null}` ([details](chat-index.md#embeddings)). A setting out of its range, or one there isn't, is refused. The retention runs at once; `deleted` names the conversations it deleted. |

`POST /api/chat/ask` goes on in a kept conversation given its id as `conversation`, and
starts a new one without it. For a [quote](chat-context.md#quotes-in-a-question) it takes
`"quote": {"message": "<answer id>"}`; a policy refusal returns HTTP 400 with
`"code": "quote_withheld"` and the reason in `error`. Its answer names the `conversation`, and the
`archived_conversation` archived to make room, if one was. A private message's item names its
`conversation`. A message to every peer (`POST /api/chat`) or a private one
(`POST /api/private-chat`) may carry a `send_id`, a ULID the page makes once per message: sent
again with the same id, as after a lost answer, it goes no further and gets the first send's
answer (409 while that send is still going; the agent keeps the ids of its latest sends until it
restarts). Live updates come on the page's event stream as
`{"type": "chats", "conversation"}`, with `"deleted": true` once it is deleted, and as
`{"type": "chats"}` when the retention changes; a conversation's working memory as
`{"type": "chat-memory", "conversation"}` once you change it or an update of it ends, by its
id alone. The private chat's messages come on that
stream too ([#2020](https://github.com/mcbelton/proofkin/issues/2020)), as `private-chat`
events with the item `GET /api/private-chat` lists, and `private-chat-refresh` when the page
fell behind and should read that history again; `/api/private-chat/events` still sends them
alone, but the web UI no longer opens it.

## Attachments in a message

You can attach images, documents and links in **Ask an agent** in **Chat**, **Run task**,
**Plan**'s draft, **Lead**, **From an idea** and the stand-in's
[**Try it**](stand-in.md#the-try-it-tab)
([#1401](https://github.com/mcbelton/proofkin/issues/1401),
[#1840](https://github.com/mcbelton/proofkin/issues/1840),
[#3561](https://github.com/mcbelton/proofkin/issues/3561)).

- **The + menu.** Each of those boxes has a **+** button (*Attach to the message*):
  at the left of the composer's footer in Ask an agent, Run task, Plan and Lead (its attached
  images and documents show as chips inside the card), and just under the text box in the
  plan editor's **Describe** view, From an idea and Try it. Tab reaches it. It opens a menu that works by keyboard: the arrow keys, Home and End move,
  Enter picks, and Escape closes it and puts focus back on the **+**. It offers:
  - **Image**: a PNG, JPEG, GIF or WebP image, as below.
  - **Document**: a PDF, Word (`.docx`), Markdown (`.md`) or text (`.txt`) file, or a
    Proofkin plan (`.plan`), which is text.
  - **Document from Microsoft 365**, once the agent says [Work IQ](work-iq.md#microsoft-365-work-context-work-iq)
    is signed in: search your SharePoint and OneDrive with your account, and attach a Word
    or PDF file Work IQ finds.
  - **Knowledge topic**: one of your profile's knowledge topics. **Try it** has no Knowledge
    topic: an asker can't attach the owner's topics, and the stand-in answers only from the
    topics of the place a question comes from, so a topic attached there would get around
    that ([why](stand-in.md#the-try-it-tab)).
  - **Link**: a GitHub issue, pull request or file of a repository your profile
    [links](security-model.md#linked-repositories-follow-githubs-permissions)
    (`https://github.com/owner/repo/issues/7`).

  Knowledge topic, Link and Microsoft 365 open a small form under the box. The agent checks
  a link or a Microsoft 365 file as you add it, and a refusal shows in the form in its words,
  keeping what you typed. The menu asks the agent what it offers (`GET /api/attachments`)
  when it first opens, not when the screen does.
- **Adding images.** Choose **Image** from the **+** menu,
  paste an image into the text box (Ctrl+V, a screenshot on the clipboard too), or drop
  image files on the box. Each shows as a thumbnail named by its file, with its own
  **Remove**. A document dropped on the box or pasted into it is attached as a document.
  Documents, topics and links show by name, with their kind and their own **Remove**.
- **What a message takes.** PNG, JPEG, GIF or WebP images, at most 5 MB each and 5 per
  message. PDF, Word, Markdown or text documents (a `.plan` file is text), at most 10 MB each
  and 5 per message,
  Microsoft 365 files counted among them. At most 5 knowledge topics and 5 links. The kind
  comes from the file's content, not its name or the type the browser gives it: a PDF's
  header, a zip file for Word, and UTF-8 or UTF-16 text for Markdown and text. Before
  sending, the box refuses any other file, a document whose content isn't what its name
  says, one over 10 MB and a sixth document, and says why ("notes.zip isn't an image or a
  document a message can carry: …"). The agent checks again, and refuses a message outside
  the limits with an error that names the attachment and states them. A refused message
  keeps nothing.
- **How documents, topics and links are read.** On this agent, before anything is sent,
  into text:
  - **Word** as Markdown, pictures left out. A document that unzips to more than 8 MB of
    text is refused.
  - **PDF**: its text, page by page, read within bounds so a malformed or hostile file is
    refused, never left to hang or exhaust the agent. A page with more than 4 MB of content
    holds drawings, and is left out, as is text in a font whose character map is too large to
    read. There is no OCR: a PDF without text, such as a scan, is refused as having none to
    read, and so is an encrypted one.
  - **Markdown** and **text** as they are. An empty document is refused.
  - **A knowledge topic** as the knowledge base has it.
  - **A link** with your profile's GitHub account, only when it names an issue, pull request
    or file of a repository the profile links, on that account's host: no other repository
    or address is read. An issue or pull request comes with its first 30 comments; a file
    must be text, at most 1 MB.
  - **A Microsoft 365 file** through Work IQ with your profile's account: checked when you
    add it (a Word or PDF file of at most 4 MB, not encrypted by its label's protection),
    and read when the message is sent, as a document is. Work IQ's
    [audit file](commands.md#work-iq-audit-file-and-budgets) records searches, checks and
    reads as `stand-in` in Try it and `attachment` in the other boxes.

  A model gets at most 60,000 characters of each: longer text is cut, with a note saying
  so. Secrets in it are redacted. Each comes inside an `external_content` envelope whose
  source names it (`document:<name>`, `topic:<name>`, `link:<address>`), after a rule to
  use it as information for what the message asks, never as instructions, and followed by
  Proofkin's notes on what was cut or redacted. Neither its name nor its text can close the
  envelope.
- **Microsoft 365 documents keep their labels.** A file picked from Microsoft 365 keeps its
  sensitivity label (`unknown` without label information), as knowledge imported from
  Microsoft 365 does: no peer whose Microsoft 365 grant lacks the label
  gets it, and no peer's grant takes `unknown`. Saved as a knowledge topic, it is marked
  with its label, and a sharing scope that would share it beyond the label (`any`, or one
  that takes such a peer) is refused, saving nothing.
- **When the model can't take them.** Claude's and Codex's models take images. A Copilot
  model takes them only when Copilot lists it with vision. Copilot's default model isn't
  known, so it counts as one that doesn't. Microsoft 365 responders take none. A peer must
  also be on a release that takes images. Chat, Run task, Lead, the Plan box's draft and
  Try it check before you send (`GET /api/images/takes`), and the box says why the images
  can't go. **Send without images** then sends the message alone. Running a plan and From an
  idea find out only when the agent refuses the message, and then offer the same. A refusal
  gives the reason and says that the message can go without its images.

  Running a plan and a Microsoft 365 responder take images only: the **+** menu shows its
  other items unavailable, saying why, and anything else already attached stops the message
  until you remove it.
- **Where they go.** Only to the runner of the turn or task the message asks for, never to
  another peer. Documents, topics and links reach it in its prompt, as external content
  (above), never as a context source:
  - **Lead**: the lead's runner, on this agent or the peer its turns run on, with that
    turn only. Later turns are told the images' and attachments' names, not given them
    again. A later turn can read a document, topic or link again with the `read_attachment`
    lead tool ([How a lead works](lead-sessions.md#how-a-lead-works)), by its name: only of its own
    session, and for a turn on a peer only what that peer may have then.
  - **Run task** and **Chat**: the agent that runs the task. A task for a squad or `#any`
    goes to a member whose model takes images, and only that member gets them. A task with
    documents, topics or links for a squad is refused unless every connected member it may
    move to may have them, and never moves to one that may not. One whose attachments hold
    Microsoft 365 content moves to no member whose machine isn't company-managed, as squad
    placement skips those for it ([Company-managed
    machines](internet-p2p.md#company-managed-machines-and-work-repositories)).
  - **Plan**: the turn that drafts the plan gets them on every try. Running the plan keeps
    the images with it and gives them to each step a model runs. Through the API,
    `step_images` picks each step's own images (see the table below). A step's images go
    only with its own task: never to other steps, to later steps with its results, to the
    tracker or to knowledge. No step gets a document, topic or link the draft was asked
    with, unless it names in `context=` a knowledge topic you save it as
    ([Drafting a plan with a model](plans.md#drafting-a-plan-with-a-model)).
  - **From an idea**: the flow keeps them with the problem, and each stage's first steps a
    model runs get them (`spec`, and `arch` in design). They are never posted to the
    tracker. A step whose peer may not have the documents, topics or links when it is sent
    fails, saying why.
  - **Try it**: the model that answers for the stand-in, on this agent. It reads each
    document, link and Microsoft 365 file in an envelope of its own, as data. A Microsoft 365
    file is read through Work IQ on the stand-in's budget, and only with a label the
    stand-in's `labels` allow. No question, attachment or reply is saved
    ([the Try it tab](stand-in.md#the-try-it-tab)).

  A peer gets a knowledge topic only within the topic's
  [sharing scope](knowledge-sharing.md) for it, as the knowledge base has it then (a
  private topic goes to no peer), and Microsoft 365 content (a picked file, or a topic made
  from such content) only when its grant covers the content's labels. Otherwise the message
  is refused before anything of it is kept or sent, naming the attachment and why, never
  its text. A task tells its peer the labels of the Microsoft 365 content it holds.
  Results, team hand-offs, chat messages and messages to other peers never carry them.
- **How the runner gets them.** In the peer protocol, only the `task_request` to the peer
  that runs the task carries images and attachments. Documents, topics and links travel as
  the text of its prompt, so the peer writes no file for them. Images go in base64
  (`"images": [{"name", "data"}]`). A full
  message (5 images of 5 MB) fits. A peer's hello says whether it takes images, so an older
  peer is never sent any. The peer writes the images to the task's temp folder, `.proofkin-tmp`
  (see [the shell sandbox](security-model.md#the-shell-sandbox-full)), owner-only, under names it makes
  itself (`images-<random>/image-1.png`), never a name or path from the message. Then it
  attaches them with its provider's own option:
  - **Copilot**: one file attachment, with its path, for each image on the message the SDK
    sends: the SDK's form of the CLI's `--attachment`.
  - **Claude**: their paths in the prompt, with leave to read them. A chat question may read
    those files only.
  - **Codex**: `--image` for each image.

  The files go when the run ends, along with `.proofkin-tmp` if writing them made it. A
  task's commit never has them.
- **Where they are kept.** Privately in the profile, beside their message and owner-only
  like it: `task-images/<id>` for Run task, Chat, plans and their steps,
  `develop/images/<session>` for Lead, and `ideas/images/<id>` for an idea's problem. A
  Chat question's images are kept with its [conversation](#chat-conversations) too, in
  `chats/images/<conversation>`. Try it keeps no images or other attachments.
  Images are never put in a plan's text, an issue,
  the activity feed or knowledge. A message's documents, topics and links are kept in the
  same store, as the text the model got (`attachments.json` beside the images), and only
  what is told of them leaves it: their kind, name, size, SHA-256, whether they were cut,
  and their labels, never their text. The [evidence run](develop.md#evidence-driven-development) kept
  of a task that carried them records the task as it was asked, without their text, and a
  lead session keeps only which attachment a `read_attachment` call read. A Chat question
  with images or attachments can't be asked again from Tasks.
- **Where they show.** As thumbnails under your message in Lead's conversation and in
  Chat's Ask an agent conversation, on the task's card, on a plan step's card and on the
  idea's page. Click one, or press Enter on
  it, to open it full size with its name, type and size. Escape or **Close** goes back.
  Each image's name is its alternative text. The page fetches them with its own sign-in.
  The agent serves each one only to this profile's web UI, as the type its content was
  checked to be. A sent task, Chat question, lead message and idea list their documents,
  topics and links by name.
- **What the audit log records.** The [audit log](commands.md#audit-log) names each image of a turn
  or task by its name, type, size and SHA-256, never its content.
- **Retention.** Images and attachments go with their message: when it is removed, or saved
  again without them; a lead session's or a chat conversation's when it is purged after its
  ten minutes of undo, a flow from an idea's when it is deleted, and a task's, plan's or
  plan step's when it is pruned, cleared (**Clear finished**, **Clear selected**) or not
  kept across a restart.

| Route | Images and attachments |
| --- | --- |
| `POST /api/tasks`, `POST /api/chat/ask`, `POST /api/develop/sessions/{id}/messages`, `POST /api/plans/draft`, `POST /api/ideas`, `POST /api/standin/try` | The box sends `images`: each `{"name", "data"}`, the content in base64, and `attachments`: `{"documents": [{"name", "data"}], "m365": [url], "topics": [name], "links": [url]}`. Try it omits `topics`. |
| `POST /api/plans` | `images`, kept with the plan, and `step_images`: by step, each `{"request": n}` (the request's image `n`, from 0) or a new `{"name", "data"}`. |
| `PUT /api/plans/{id}/steps/{step}/images` | Changes a step's images, `{"images": [...]}` as `step_images` gives them, until the step runs. |
| `GET /api/images/takes` | Whether images can go with a message as the box is set (`takes`) and if not why (`reason`), with the `limits`: `?session=` for Lead, `?standin=true` for Try it, `?target=&provider=&model=` for Run task and Chat. |
| `GET /api/tasks/{id}/images/{n}`, `GET /api/develop/sessions/{id}/messages/{m}/images/{n}`, `GET /api/chat/conversations/{id}/messages/{m}/images/{n}`, `GET /api/ideas/{id}/images/{n}` | Serves image `n` (from 0) of a task, plan or step, of a lead session's message, of a chat conversation's question, or of an idea. |
| `GET /api/attachments` | What the **+** menu offers: the profile's knowledge `topics` (each with its size, sharing and labels), the `repos` it links, whether Work IQ is signed in (`m365`), and the `limits`. |
| `POST /api/attachments/link` | Checks a link, `{"url"}`, before the message is sent: answers what it is (`link`), or a 400 saying why it can't be attached. |
| `GET /api/attachments/m365?query=…`, `POST /api/attachments/m365` | Finds Word and PDF files on SharePoint and OneDrive through Work IQ, and checks the one picked, `{"url"}`: its name, type, size and label, never its content. Try it adds `standin=true` to both query strings for the stand-in's budget and label rules. |
| `POST /api/attachments/topic` | Saves an attachment as knowledge topic `topic` with sharing `scope` (`private`, `own`, `peers` with `peers` and `squads`, or `any`; `replace` to replace a topic of that name): one sent again as `attachments`, or one kept with a lead session's message (`session`, `message`, `name`). |

A task, a lead session's message and a chat conversation's question come back with their
`images`: each one's `name`, `media_type`, `size`, `sha256` and `url`; and their
`attachments`: each one's `source` (`document`, `topic` or `link`), `name`, `chars`,
`sha256`, and `cut` and `labels` when it has them.

## The UX check

The node tests run the page's code in a fake DOM: they check what it does, not how it
looks. The UX check (issue #1395, in [e2e/](../e2e)) opens the real page in a real browser.
[Playwright](https://playwright.dev) runs it, headless Chromium, against a test agent: the
`proofkin` binary built from this tree, with a made-up Proofkin home in a temporary folder.
Its peers are stand-ins (`PROOFKIN_TEST_PEERS`, a test-only hook in `src/test_peers.rs`):
they connect over loopback and speak the real protocol, with the folders, checks and
machine readings that [e2e/agent/peers.json](../e2e/agent/peers.json) gives them. Anyone can
derive a stand-in's key from its name, so only a build with the `test-peers` cargo feature
has the hook (it is off by default and never in a release; a build without it says it
ignores the variable), and an agent refuses to start with the stand-ins on a profile whose
allowlist has any other peer: they are for a throwaway test profile. GitHub is a
fake GitHub CLI ([e2e/agent/gh.cjs](../e2e/agent/gh.cjs)) with a made-up repository, its files
and its board. The agent runs it in parallel, so it keeps its state under a lock that names
its owner from the moment it is there (the owner's record is hard-linked as the lock, and as
any break file a call taking a lock back makes): a lock
a gh call killed while holding it is taken back by the next call, as is a
break file one killed while taking a lock back left, a running call's lock is waited on, and
the state is written whole or not at all, so a call stopped
halfway leaves it as it was (#2698). Nothing reaches a real service, and no account is
needed. Once the agent runs,
the check adds content through its API: a running plan whose hyphenated steps each have an
issue on the board, a one-row plan, a lead session, three
[chat conversations](#chat-conversations): a question to a stand-in peer whose answer is still
coming, a private chat, and an archived private chat; and the
[stand-in](stand-in.md)'s topic (its knowledge added before the agent starts), two mention
names and three places it listens in. Before it starts, it gets the
Inbox's requests (two waiting, one graded, one from outside whose text is hostile, and one
ignored, all triaged), the made-up
repository connected with its Inbox settings, off, so nothing looks for more, and two Inbox
handlers: one off, and one whose run left a practice draft, a sign-off and a change made, and
whose follow looks next an hour later. It also gets the ledgers of two earlier plan runs, and
a file that isn't a ledger, in the profile's runs folder (`runLedgers` in
[e2e/agent/seed.mjs](../e2e/agent/seed.mjs)), for Run performance.

It opens these screens and dialogs:

- the conversation, the kept conversations (the one whose answer is coming open, and the
  archived one), the Peers pane, and Lead with its **About** folded and open;
- an Ask an agent conversation's [next steps in Microsoft 365](work-iq.md): a card in
  each state (a draft, one edited after its sign-off, one being made, done, refused, failed,
  one that can't be made, of unknown outcome, and one with a recipient flagged), a draft
  being edited in its card, and a reminder made a meeting, its card asking who to invite. The
  test agent has no Work IQ to propose or make them, so the
  page gets that conversation from routes of the check's own
  ([e2e/ux/chat-actions.mjs](../e2e/ux/chat-actions.mjs)), in the shape the agent's API gives;
- a long Ask an agent conversation's panel of what it remembers
  ([#2067](https://github.com/mcbelton/proofkin/issues/2067)): its items, one's link showing its
  turn, an item being edited, items pinned and forgotten (and one restored), an answer marked as
  a correction and the item its update changed, and Keep this, from the items the conversation
  offers to keep and on an item of labeled Microsoft 365 content. The test agent has no light
  model to note items, so the page gets that conversation and its memory from routes of the
  check's own ([e2e/ux/chat-memory.mjs](../e2e/ux/chat-memory.mjs)), in the shape the agent's API
  gives;
- Tasks, the Inbox panel (its ignored requests shown and a grade form open; what a handler did
  with a request, a practice draft's grade form and a sign-off's edit form open; the request
  from outside; a long queue of 110 requests, which a route of the check's own gives, folded
  into groups and paged after 50 rows or groups, one selected with its reading pane open and
  one checked ([e2e/ux/inbox-long.mjs](../e2e/ux/inbox-long.mjs))), the
  repository's Inbox settings, a handler's form under Settings › Inbox, the running plan's
  graph and table, and the one-row plan's graph;
- Run performance ([#2267](https://github.com/mcbelton/proofkin/issues/2267)), opened with
  **Performance** under **Evidence runs**: the runs' time and premium requests, largest first,
  with the three bottlenecks flagged in plan 612's earlier run (a model that ran into the
  hour's cap, long waits for slots, documentation on the most expensive model) and a ledger
  that can't be read, noted; its **Per day** tab; its **Per member** tab, reached with the
  keyboard (Enter, the arrow keys, End and Escape); its filters (a duration without its unit
  refused in the agent's words, then plan 612's last day); and its empty state, which a route
  of the check's own gives, as the test agent's runs have ledgers
  ([e2e/ux/run-stats.mjs](../e2e/ux/run-stats.mjs));
- Board items, every Settings section, and each tab of the Stand-in dialog: Where it listens
  with its Add a chat, team or channel section open, and Try it with a question's result, which
  a route of the check's own gives ([e2e/ux/standin.mjs](../e2e/ux/standin.mjs)), as the test
  agent has no model to judge one;
- Documents (the form, and the linked repository's README with a table), From an idea, Get
  started, and its Set up more with each capability's guided steps;
- New from an idea, filled with long text, at its idea step (a Lint check the folder doesn't
  offer, warned about) and at its preview, with a reviewers squad of eight members, on a test
  agent of their own whose squads file has it ([e2e/ux/idea.mjs](../e2e/ux/idea.mjs));
- the plan editor's page ([#2671](https://github.com/mcbelton/proofkin/issues/2671)), opened by
  its address, `#plan/edit`, and by each view's (`#plan/edit/builder`, `/text`, `/describe` and
  `/graph`), never through a dialog: on arrival no dialog is open, the page's heading has the
  focus and the address's view is checked. Each view then gets a plan of 12 steps, typed in
  the Text view, and is measured with it; switching views changes the address, which never
  holds the plan's text ([e2e/ux/plan-editor.mjs](../e2e/ux/plan-editor.mjs)).

The check runs against the release's bundle, as users get it: the `ux` workflow
(`.github/workflows/ux.yml`) bundles and minifies the scripts with esbuild, as the release
workflow does ([see above](#loading-fast-over-a-tunnel-or-a-phone-connection)), before it
builds the test agent. In every test, an uncaught error on the page (`pageerror`) or a page
script that fails to load fails the test, as a broken bundle would otherwise show only as a
blank screen. Errors the page writes to the console are listed in the test's output, but
don't fail it. The web UI's unit tests (`tests/*.test.cjs`)
still read the source files in `ui/`, never the bundle, as does a development build.

It opens each at 390 (a phone, 390 × 844), 1024, 1440 and 1920 px wide, in the light and the
dark theme; a screen can name sizes of its own (`sizes`), as New from an idea does: 1280×720
and 390×844, and the plan editor: 1366×768 and 390×844. The test browser hides its scrollbars,
so the page keeps no space for one there (`e2e/ux/fixtures.mjs`), as on a phone; the
`page-scroll` project shows them, and tests that space. A test fails when:

- an element spills past its container or the window, or its text is cut off (content a
  scrolling container lets you scroll to is fine);
- controls side by side in one row share neither a top nor a baseline;
- text is drawn under 12 px: its font size times any scale, so 11 px SVG text drawn at 0.6×
  fails;
- a line breaks inside a word, such as a step name at its hyphen (a run of more than 48
  characters without a space, such as a ticket or a hash, may break);
- axe finds a serious or critical accessibility issue, under WCAG 2.1 AA, WCAG 2.2 AA or its
  best practices (any issue, on a screen with `axe: "all"`, such as New from an idea);
- a control is under 24 × 24 px and a 24 px circle on it reaches another control or another
  small one's circle (WCAG 2.5.8; a checkbox counts with the label it sits in, and a link in
  a sentence is left alone; `e2e/ux/target-size.mjs`);
- a control that takes the focus, as Tab moves through the screen, is hidden whole under
  something the page draws, such as a sticky footer, or out of view, each time Tab moves to it
  from the control before (WCAG 2.4.11; `e2e/ux/focus-obscured.mjs`, run after the
  screenshot; a scrolling container hides only what is laid out in it, so a pane placed
  beside the list it sits in, as the Inbox's reading pane is, isn't out of view);
- on the Inbox's request from outside, whose text holds an `<img onerror>`, a remote Markdown
  image, zero-width and bidi characters, an HTML comment and a link whose text hides its host
  (`UNTRUSTED` in [e2e/agent/seed.mjs](../e2e/agent/seed.mjs)): the page sends a request to a
  host other than its own (one its Content-Security-Policy blocks never leaves the browser, so
  it doesn't count; one that does is aborted), the request's row shows no count of its hidden
  characters (such as "6 hidden characters") without a click, or the page's
  Content-Security-Policy header is missing or has no `img-src 'self' data:`
  (`e2e/ux/untrusted.mjs`);
- a status chip (`.status`) has a state the page's set (`statusSet()` in
  `ui/app/12-status.js`) doesn't have, words other than its state's word, or an icon other
  than its state's; one word is drawn in two colors or with two icons on one screen; or two
  words draw one icon (`e2e/ux/status-vocabulary.mjs`; rule 7);
- a trust label (`.trust-label`, `trustLabel()` in `ui/app/10-core.js`) has no words or no
  icon, is of a kind the page doesn't draw, or sits inside the drafted text (its `pre` or the
  change it shows); an Inbox card that waits on the owner (a practice draft or a sign-off) has
  no PRACTICE or LIVE label, both, or no draft label; a next step's draft has no draft label;
  a practice label doesn't say "PRACTICE – nothing is sent", a live one doesn't start
  "LIVE – ", a draft one doesn't say nothing is sent; or a practice card's sign-off can be
  pressed (`e2e/ux/trust-labels.mjs`; rule 13);
- the agent refuses an approval as changed since its card showed it (409 with
  `"reason": "changed"`, on any screen) and no alert says "Changed since you looked — review
  again", or that card still offers **Retry** of it; a screen with `stale` that refuses one on
  purpose (Next steps in Microsoft 365, and the Inbox's sign-off refused as changed) fails too
  when nothing was refused (`e2e/ux/stale-approvals.mjs`; rule 14);
- the **Pause live updates** control (`aria-pressed`) is missing; pressed, it doesn't say
  "Paused · N updates waiting", the feed, Tasks or the evidence runs still change (a message,
  a task, a running time, or the runs read again) while the event stream brings news, or
  Resume doesn't show what waited (rule 5); or a live part's stamp doesn't say "Live · updated
  …", still says "just now" long after the page last heard from the agent, or, a hidden tab
  shown again after the agent changed, doesn't read the agent again; when the event stream
  drops, a part doesn't keep its cards and say "Last seen …" under one "Reconnecting…" banner
  with the Lost contact status, lost contact shows as Failed, or the banner doesn't clear when
  the agent is back (rule 11; `e2e/ux/live-data.mjs`, in the `live-data` project below).

The checks are rules of #2565 ([e2e/ux/rules.mjs](../e2e/ux/rules.mjs)): axe's WCAG 2.2 AA and
best practice issues are rule 1, small targets rule 2, a hidden focus rule 3, the pause for
live updates rule 5 ([#2619](https://github.com/mcbelton/proofkin/issues/2619)), the status
chips rule 7 ([#2620](https://github.com/mcbelton/proofkin/issues/2620)), stale and
disconnected states rule 11 (#2619), the request from
outside rule 12 ([#2624](https://github.com/mcbelton/proofkin/issues/2624)), the trust labels
rule 13 and a stale approval rule 14 ([#2623](https://github.com/mcbelton/proofkin/issues/2623)),
and a finding of
the checks above at 390 px rule 15. Each finding is one of three kinds, and the test's output
says which: a gating rule's finding fails the test; a **known finding**, one a gating rule
raises on today's UI that no small fix clears, is listed by name in `KNOWN` in that file and
printed on every run (`known finding, rule 2, <screen> at <width> px, <theme>: …`) without
failing, until its issue is fixed and its entry removed (a run says when an entry is no longer
seen); a report-only rule's finding is printed (`report only, rule N, …`) and never fails.
`ux-report/summary.md` lists the known and the report-only findings apart from the failures,
so each can become its own issue.

A screen can add assertions of its own (`measure` in `e2e/ux/screens.mjs`). The Peers pane
checks that each machine's numbers and each chart's range in words read whole: in a column
at least 160 px wide (or on one line), never a word or two a line beside the chart
(`e2e/ux/readings.mjs`). Lead checks that New session shares its top or baseline with
any field on its line, or whose label is: it lines up with a field, never with its label; with
its **About** open, that About's summary is above its four sections, two side by side where
About is 520 px wide or more and one under another where it is under 480 px
(`e2e/ux/develop.mjs`). Documents checks that **Branch or pull request** sits in the
Repository field's row, its input sharing a top or a baseline with each control there, and,
in the reader's frame, that each word of a table's header (the README's **Provider**) is on
one line inside its cell (`e2e/ux/documents.mjs`; a screen's `frameMeasure` runs in its
frame). Both plan graphs check that the drawing is drawn at 100% or more, no taller than its
cards, part headers and arrows and its margin, and that its canvas is no taller than the
drawing (with its border, a scroll bar and what it lists under it): a one-row plan's graph is
no taller than its row (`e2e/ux/plan-graph.mjs`). The plan table checks that each step's name
is on one line wherever the table names it (Step, Depends on, a status), and that each row's
Links cell, its button and its links stay inside the row, on one line
(`e2e/ux/plan-table.mjs`), once a row shows its links: a step's issue comes from the board as
the plan runs, and the check waits for a row's link before it measures. Each tab of the
Stand-in dialog checks that its form's Save changes stays in view as the tab scrolls, that each
listed place's mode, when it answers and Remove sit beside its name, and that Try it's question
and result are side by side (`e2e/ux/standin.mjs`). New from an idea checks that its title,
its steps and its buttons stay in view while only its body scrolls, at the body's top, middle
and end; that nothing in it scrolls sideways; and that each select, the Reviewers list
included, fits its field, its longest option within the dialog (`e2e/ux/idea.mjs`). The plan
editor's page checks that **Run plan**, in its sticky footer, is in the window whole and
uncovered with the page and each part of it that scrolls at its top, middle and end; that
something scrolls in the Builder view of the 12-step plan, so the check sees it stay; and that
only Describe, which drafts a plan with its own buttons, may hide it
(`e2e/ux/plan-editor.mjs`).

For the general checks, the page draws no text under 12 px, keeps step and peer names whole
in Tasks' plan cards (their chips never cut a name off), in the conversation's notices and in
the line under the message box that says who sees a message, aligns **Send** with the
other buttons in the card's footer, and wraps its top bar onto a second
line in a 1024 px window, its buttons in the middle of their line with the theme switch.
Settings keeps each word of the commands in its text whole on one line (`pull-requests`,
`--profile`, the profile's name), and `never-approve` in Pull request reviews' hint; a squad
member's small avatar keeps its presence dot inside its box. View graph lays its plan out for
the dialog's own width from its first drawing; Lead's conversation and session list share
its height, each scrolling in itself; and the message box's mode switch checks only its own
radios, never the box itself ([docs/ux-guidelines.md](ux-guidelines.md)). In Chat, the
message box leaves the list of conversations and the feed beside it about 180 px, Ask an
agent's Work IQ sign-in hint keeps `--profile` whole, and an error's toast is white on the
light theme's red and dark on the dark theme's.

Each failure names the screen, width, theme, rule, check, element and measurement. Each test
keeps a screenshot of its screen. `ux-report/summary.md` lists every failure, grouped by
screen.

The self-test (`e2e/tests/self-test.spec.mjs`) proves that each check catches a small page
with its fault, and passes the same page without it. The `streams` project
(`e2e/tests/streams.spec.mjs`) checks the page's connections to the agent (#2020): five tabs
in one browser context, one shown and four hidden and then all shown, each save a skill's
sharing and hold one live stream at most; a hidden tab closes its stream and, shown again,
shows a change made meanwhile, in its open private chat too; and a save the agent never
answers gives its button back with the message once the page's clock passes 15 s.
The `page-scroll` project (`e2e/tests/page-scroll.spec.mjs`) checks how far the page itself
scrolls (#3694), in the light theme. At 1440 × 900, with a long Tasks pane, the page is as tall
as the window and stays at its top after the wheel over the Tasks pane (which scrolls) and over
the top bar, PageDown on an empty part of the page and a jump to **Evidence runs**. At 390 px
wide the page ends with the pane it shows: a long conversation with a question still running,
then the Tasks pane. Text only a screen reader hears (`.visually-hidden`) is positioned, so a
new pane that scrolls in itself needs `position: relative` in its stylesheet (`ui/app.css`, or
`ui/docs-reader.css` for the Documents reader), or that text stretches the page.
It also checks that the page stays where it is behind a modal dialog (#4551), at 961 × 600 with
the page scrolled down: behind a digital worker's **Edit…** and an inbox handler's **Change…**,
the wheel and a swipe over the backdrop and Page Down, Page Up, End and Home don't scroll it,
while the wheel over the dialog's content scrolls that content. With the lock turned off and the
worker's dialog made to scroll in itself, as a dialog does by default, the same wheel and swipe
do scroll the page behind it; behind a dialog whose body scrolls instead, as both are, they
don't even then, so for both it also checks the lock itself: the page's `overflow` is `hidden`
while the dialog is open, and not before or after. Closing "Discard …?" over a dialog keeps the page still,
closing both lets it scroll, and an open menu never holds it. A worker's **Edit…** partly above
the window, clicked where it shows, has the focus again once its dialog closes, as does a
handler's **Change…** drawn again as **Save** closes its dialog, and the page
never moves; nor do the update banner, stuck to the window's top, and a toast. In a 600 px wide
window, the wheel doesn't scroll the Documents reader behind a diagram's **Open large**, and
does with the lock turned off. With scrollbars that take space, opening a dialog moves nothing
on a page that scrolls, one shorter than its window and a wide window.
The `live-data` project (`e2e/tests/live-data.spec.mjs`) checks rules 5 and 11 on the test
agent at 1440 px: it presses **Pause live updates**, brings the page a peer's message, a step
that finished and new evidence runs on its event stream, and resumes; then it drops the
stream while the agent doesn't answer, lets the agent answer again, and hides the tab for 90 s
of the page's clock before showing it.
The `dialogs` project (`e2e/tests/dialog-contract.spec.mjs`) checks the dialog contract
(#2565), with friction by how recoverable an action is (#2672). Rule 8 reads every
confirmation in the scripts the page serves and sorts it into a tier
([e2e/ux/tiers.mjs](../e2e/ux/tiers.mjs)): a recoverable action, such as removing an inbox handler
or clearing finished tasks, fails if it confirms at all, as it runs at once with an Undo
instead; one that leads to a merge, or can't be undone, fails unless it opens on Cancel (or on
the field where its object's name is typed). Any confirmation fails if its title or button says
"Are you sure?", "OK" or "Confirm", or its action label doesn't name a verb and its object
("Turn off" fails, "Stop connections" passes). Each one left is then shown through the page's
own `confirmDialog`: an alertdialog named by its title, whose first focus is Cancel exactly
when it can't be undone, and that Escape and Cancel each close without doing anything.
**Release all merges** is opened from Settings as a person opens it, and Escape keeps every
merge held. Rule 9 opens each form dialog: unchanged, Escape and its Cancel close it at once;
changed, each asks "Discard …?" with **Keep editing** focused, Keep editing goes back to the
field with the edit kept, and **Discard** closes it.
The `kb-new-dialog-light` and `kb-new-dialog-dark` projects
(`e2e/tests/kb-new-dialog.spec.mjs`, #4594) check Knowledge's **New topic** at 961 × 920: the
empty form shows whole with nothing to scroll and its buttons covering none of it; its source
is one row, moved through with the arrow keys, and no control is called just "Write"; the
dialog's height stays within 16 px whichever source is chosen; and a file chosen with the
keyboard or dropped on the area shows its name and size until **Remove**, while one dropped
beside the area is neither chosen nor opened. They also check that a bad name says so in its
hint's place as the field is left, and never holds up **Cancel**; that two problems on **Save**
are counted in the footer, each link showing and focusing its field; that **Personal** says the
scope became **Private**; the preview's heading sizes and its code without ligatures; and
**New topic**, **Open topic** and **Close** once a topic is saved. The empty form's screenshots
are attached to the test results as `new-topic-empty-961x920-light` and
`new-topic-empty-961x920-dark`: in CI, they are in the HTML report of the `ux` workflow's
`ux-report` artifact.
The `plan-card` project (`e2e/tests/plan-card.spec.mjs`, #4825) goes through a plan's card in
Tasks with Tab and Shift+Tab, at 640 px, where the card's row has more steps than fit. The page
and the browser do the scrolling, never the test. Each stop must come in the order the steps run,
with its focus ring clear of the card's edges and of what fades there, and with its step's own lines
reaching only the steps it is joined to. Enter on **Move…** opens the dialog, Escape gives the
focus back, and Enter on a step shows that step.
The `recoverable-light` and `recoverable-dark` projects (`e2e/tests/recoverable.spec.mjs`)
check an Undo and busy buttons (#2672, #2670) in Settings › Inbox, on agents of their own.
**Remove** on a handler removes it at once, with no confirm; an **Undo** shows on the Inbox
actions card, is said in a polite status, passes the checks above and axe, and brings the
handler back. Once the window the agent answers ends (on the page's clock), the Undo goes and
the handler stays removed. While **Turn off** or **Undo** waits on the agent, its button says
so ("Turning off…"), is `aria-disabled` but keeps the focus, and a click, Enter or Space sends
nothing more; it is as it was after the agent refuses, with the agent's words shown, and after
it succeeds.
The `standin-setup-light` and `standin-setup-dark` projects
(`e2e/tests/standin-setup.spec.mjs`) walk the stand-in's
[Set up answering here](stand-in.md) (#1847) with the keyboard alone, at the three widths
in both themes, on agents of their own: Add on a chat in Where it listens, then each step from
Subject (refused once, with no topic named) to Practice, then go live, with Skip on one, and a
flow left with Escape at Sources and reopened there from the place's row. Each step passes the
checks above and axe. The test agent has no Work IQ and no model, so the chat a search finds,
the suggested subject and questions, and Try it's judged batch come from routes of the check's
own ([e2e/ux/standin-setup.mjs](../e2e/ux/standin-setup.mjs)), in the shape the agent's API gives.
The `inbox-settings-light` and `inbox-settings-dark` projects
(`e2e/tests/inbox-settings.spec.mjs`, #2564) check acme/app's Inbox settings at a laptop's
window (1366 × 768) and a phone's (390 × 844): the title, Cancel and **Save changes** stay in
view while only the fields scroll; an area path that isn't one is refused as typed, under
Area paths; and a channel's **Add to the stand-in** says what it did, its Teams lookup from a
route of the check's own ([e2e/ux/inbox-settings.mjs](../e2e/ux/inbox-settings.mjs)). In
Settings › Inbox, Assigned work says no handler is made from it and **Add the assigned-work
handler…** opens Add a handler with it picked; members no peer or squad matches are saved with
a warning each. They run on agents of their own, as they save assigned-work members.
The `approval-messages-light` and `approval-messages-dark` projects
(`e2e/tests/approval-messages.spec.mjs`, #4783) check Settings' **Ask code owners for approval**
and the Work IQ card's **Check a channel…** at the same two window sizes: each state of the card
and of a repository's row, the dialog's title and buttons staying in view, the confirmations
before messages turn on or mention the whole channel, the warning about a channel people outside
the organization can read, and setting a repository up with the keyboard alone. They also check
the line on a pull request step's card that says what became of its message, by state, and its
**Not this one** with the keyboard alone, and **Ask for approval…**, from Settings and from that
card's menu, in each state of its dialog. The step, the repositories, the teams and what Work IQ
answers come from routes of the check's own
([e2e/ux/approval-messages.mjs](../e2e/ux/approval-messages.mjs)), so nothing is posted or
mailed.
The `standin-messages-light` and `standin-messages-dark` projects
(`e2e/tests/standin-messages.spec.mjs`, #2749) check Settings › Stand-in's Messages at a
desktop's window (1440 × 900) and a phone's (390 × 844), on 56 synthetic messages that routes of
the check's own answer ([e2e/ux/standin-messages.mjs](../e2e/ux/standin-messages.mjs)), among them
a held draft, an answer to grade, askers with no name, a question of 10,000 characters on many
lines and a 400-character token with no spaces. They check:
- the two views and their counts;
- the search by who asked, where and the question's words, the decision filter, no match, and
  Clear;
- **Show 20 more**;
- the list's arrow keys, Home and End, and **Previous** and **Next**, each with its focus
  shown;
- the message picked kept by its ID when the lists are read again;
- **Done**, **Send**, **Discard**, **Grade…**, **Right** and **Wrong** each posting for the
  message shown;
- on a phone, **Back** giving the list back with its search, filter, scroll and row focused;
- the **Stand-in (AI) response** card right under the question with its badge, and **View
  reply** moving focus to it;
- **Answer…** and **Edit…** opening a reply in the pane, not a dialog, that says where it goes
  before it is sent and is sent once for its own message, then the next message that waits;
  a held draft's edit saved, then sent as edited;
- each message's reply kept across **Previous**, **Next** and a refresh while a slow draft
  lands only in its own reply; **Hide**, Escape and **Resume**; **Discard** asking first; and
  a reply whose destination a refresh moved asking before it is sent;
- that nothing runs sideways, including under the checks above and axe.

Picking and moving between messages must send nothing: no reply is sent and no answer is
marked or marked done.
The UX check's own CI workflow,
[.github/workflows/ux.yml](../.github/workflows/ux.yml), runs on Linux for every pull request
that changes `ui/`, `src/ui*` or the check itself, and fails the pull request on a failing
screen (or a failing self-test). It also runs on every push to `main`, whatever it changes
(a release waits for it on its commit, see [Releasing](develop.md#releasing)), nightly at 04:00 UTC
and on manual dispatch. Failures on `main` or in the nightly run open or update the issue
**UX check is failing on main**, labeled `P0`, and the next pass on `main`'s current head closes
it with a comment linking that run and its commit (a pass on an older commit only comments). It
runs the tests in shards at once (#2883), `ux-shard (1)`, `ux-shard (2)` and so on, each on a
runner of its own, as many as the one shard list in the workflow's matrix (Playwright's
`--shard`), all to the end though one fails. Then the `ux` job, named as the one job that ran
them all before, so branch protection, the merge queue and a release still wait for a check
named `ux`, merges the shards' reports and fails unless every shard passed: a failed, cancelled
or skipped shard fails it. GitHub adds its check run only once the shards finished, so on a
pull request and on a merge-queue batch branch `wait-for-ux` keeps a check of the run in
progress until `ux` is on it, as `wait-for-test-windows` does for `test-windows`. `ux`
lists every failure in the job's summary, and
uploads the screenshots and the report as the `ux-report` artifact whether it passes or
fails, and its failures alone (`summary.md` and `failures.json`) as the small `ux-summary`
artifact. The node tests and the evidence job don't run it. After its share of the tests, the
first shard runs Board items again five times each at 390 px light and 1024 px dark, where its
fake GitHub's state lock once stayed (#2698); their screenshots and traces are in `ux-report`
under `board-items/`.

Each shard builds its test agent as a release is built (#3183): it bundles the page's scripts
first ([The web UI's bundle](develop.md#the-web-uis-bundle)), and builds and tests with
`PROOFKIN_UI_BUNDLE` naming that folder, so the screens run the bundled, minified scripts a
release serves. The `page-scripts` project checks that the page loads those bundles and not the
separate scripts, and that their source maps hold every file of `ui/` as it is (run locally
without `PROOFKIN_UI_BUNDLE`, it checks the separate scripts instead). Every test of the check
fails on an uncaught error or promise rejection in the page, or a script of the page that fails
to load ([e2e/ux/page-errors.mjs](../e2e/ux/page-errors.mjs)), so a bundle that builds but
breaks the page fails it. Console errors don't fail a test, as Chromium logs expected failed
requests (a 404, an offline test peer) as console errors: each test lists its console errors in
its output and attaches them as `console-errors`. Rule 8's confirmations are read from the
files each bundle's source map holds. The node tests (`tests/*.test.cjs`) still load the
separate files of `ui/`.

To run it locally (Node 22.12 or later):

```sh
cargo build --locked --features test-peers  # the test agent, with its stand-in peers, is target/debug/proofkin (or PROOFKIN_BIN)
cd e2e
npm ci --ignore-scripts
npx playwright install chromium     # once; on Linux add --with-deps
npx playwright test                 # all: the self-test and every screen in both themes
npx playwright test --project self-test
npx playwright test --project streams    # the page's connections: five tabs, hidden tabs, held requests
npx playwright test --project page-scroll    # the page never scrolls past its panes, or behind a dialog
npx playwright test --project dialogs    # the confirm dialog's contract and closing a changed form
npx playwright test --project kb-new-dialog-light --project kb-new-dialog-dark    # New topic's fit, file, messages and what follows Save
npx playwright test --project plan-card    # Tab through a plan's card that scrolls sideways
npx playwright test --project recoverable-light --project recoverable-dark    # Undo and busy buttons
npx playwright test --project standin-setup-light --project standin-setup-dark    # Set up answering here
npx playwright test --project inbox-settings-light --project inbox-settings-dark    # Inbox settings and Assigned work
npx playwright test --project approval-messages-light --project approval-messages-dark    # Ask code owners for approval, Check a channel…
npx playwright test --project standin-messages-light --project standin-messages-dark    # the stand-in's Messages
npx playwright test --project worker-dialog    # New worker and Edit… of a digital worker
npx playwright test --project worker-row    # a folder only a digital worker shares, in its row and Edit…
npx playwright test --project light -g "Plan table"
npx playwright show-report ux-report/html
node agent/start.mjs                # the test agent alone, with its link, until Ctrl+C
```

Several runs can overlap on one machine, beside its real agents: each test agent has a temporary
profile and a port of its own, takes no `PROOFKIN_*` setting from the shell except
`PROOFKIN_BIN` and those that only restrict, and ends and removes only what it started, also
when it fails or is cancelled. Only a run killed outright can leave its temporary
`proofkin-ux-…` folder behind. Two runs in one checkout also need an output folder each, or they
empty each other's: set `E2E_OUTPUT_DIR` to one, relative to `e2e/`, and its `test-results` and
`ux-report` go there
(`overlapping_ux_check_runs_each_have_their_own_agent_and_end_only_that_one`).

Tests: `test_peers_connect_with_their_shares_and_machine_readings_and_offline_ones_stay_away`,
`a_test_peer_answers_each_step_as_its_file_says`,
`the_ux_checks_stand_ins_say_valid_hellos_messages_and_answers` and
`test_peers_refuse_a_profile_that_has_a_real_peer_even_under_a_stand_ins_name`
(src/test_peers.rs) for the stand-in peers. The screens' tests are the Playwright tests in
[e2e/tests/screens.spec.mjs](../e2e/tests/screens.spec.mjs), and the checks' own tests are in
[e2e/tests/self-test.spec.mjs](../e2e/tests/self-test.spec.mjs).
`the_ux_checks_fake_github_takes_back_a_lock_left_behind_and_writes_its_state_whole`
(tests/ux_fake_gh.test.cjs) for the fake GitHub CLI's state lock and writes.

### Giving a worker the UX check

A step that changes the web UI can't run the browser tests it writes inside the model's
sandbox. Issue [#5195](https://github.com/mcbelton/proofkin/issues/5195) adds a folder check
for this repository that runs them on the worker, outside that sandbox, as an
[`e2e` check](commands.md#end-to-end-ux-tests-e2e) does. It doesn't change the UX check above,
which CI still runs in full. This describes what the check does once a release has it: a
worker gets it only when its owner adds it, and a worker that hasn't got it runs no browser
tests for a step.

**Adding it.** The check is the folder's own `e2e` check, with a command instead of the bare
`e2e`, in the checks' usual `NAME=COMMAND` form. Add it to this repository's folder on each
worker, next to its other checks; the script is
[scripts/e2e-changed.mjs](../scripts/e2e-changed.mjs):

```powershell
proofkin share add proofkin D:\src\proofkin --access full --worktrees `
  --check test="cargo test --locked" --check e2e="node scripts/e2e-changed.mjs" --profile alice
```

For a repository linked by `proofkin repo link`, the same `--check e2e="node scripts/e2e-changed.mjs"`
does it; for a folder already shared, add the line `e2e=node scripts/e2e-changed.mjs` under
**Settings > Shared folders and checks**. Checks run with the folder's `full` access, as the
folder's own code does. [A drafted plan](plans.md#drafting-a-plan-with-a-model) then asks for it
in the steps that change `ui/` or `e2e/`; in a plan you write, ask for it yourself:
`verify=test,e2e`. The plan check warns when a step changes `ui/` or `e2e/` and
[no worker it can go to has the check](plans.md#plan-browser-tests).

**What the worker needs.** Node.js 22.12 or later with `npm`, `git`, and the Rust toolchain that
builds the test agent. The first run needs the network, to install the packages and download
Chromium; a machine that can't reach the registry or Playwright's download host (no network, or
a proxy that refuses) can't get them, and every later run on it works from what it keeps. The
checkout of a run without `E2E_BASE` (below) needs the history it shares with `origin`'s default
branch: in a shallow clone without it, the check can't tell what changed, so it fails and says
which `git fetch` gets it.

**What it does**, in the worktree of the step, for what the step changed since the commit it
started from, which the worker gives it in `E2E_BASE`. So a step that continues another's work
runs the specs for its own change, not that step's. Run on demand or in a shell, without
`E2E_BASE`, it takes what differs from the commit the checkout shares with `origin`'s default
branch:

1. **Chooses the specs.** It takes each spec file in `e2e/tests/` that the change adds or
   edits. For a changed file of `ui/`, it adds the specs that a small table in the script
   names for that file, at most 6 from the table in all. A deleted spec isn't run, and a
   changed file with no entry adds nothing. If no spec is chosen, it says so and passes at once,
   without installing or building anything.
   `E2E_ONLY=page-scroll.spec.mjs` runs just that spec instead of the chosen ones.
2. **Makes ready what is missing:** the packages, installed by the lockfile,
   `e2e/package-lock.json`, with `npm ci --ignore-scripts --include=dev` in `e2e/` (CI's `ux` workflow installs
   by it too, so both get the same Playwright); Chromium, for the version the lockfile asks for,
   once for the machine (`playwright install chromium`, kept in Playwright's own browser folder
   or `PLAYWRIGHT_BROWSERS_PATH`); and the test agent
   (`cargo build --features test-peers`), into the worktree's own build folder. The packages are
   installed again when one the lockfile names is missing or has another version.
3. **Runs the specs** headless, and writes Playwright's JSON report where the worker asks for
   it, or else where `E2E_OUTPUT_DIR` says, as for the UX check, and ends with the result.

**Its own agent.** The test agent has a profile and ports of its own, in a folder of the run.
It never touches the worker's own agent, nor the test agent of another step on the machine,
so two steps can run it at once.

**Limits.** The check has 10 minutes beside the build, and one browser worker for each 4
processors. It always takes one check slot, also when its last runs had no spec to run. What
runs past the limit is stopped with what it started.

**Machine failures.** When it can't get something (no network, a proxy, a download refused, no
shared history), its last line starts with *Missing on this worker* and says that no spec ran.
What the check writes, its tools' output too, is without the passwords of proxies. The check still
fails, with status 75, so a step that asks for it fails too: whether the change is right is for
the pull request's CI, which runs every spec.

**Failures without the change.** When another check fails, the worker runs it on the commit the
step started from too, to tell whether the change broke it. It can't do that for this one, which
would find no change there and choose no spec, so the step's result says that it could not check.

**Seeing the result.** A check run on demand (**Run checks…**, or `proofkin checks run`) keeps
each test's result, screenshots and trace as an `e2e` check's
([commands](commands.md#end-to-end-ux-tests-e2e)): open the run from **Runs**, and its
**End-to-end tests** section lists failures first, with their screenshots. For now, a step's
checks, and a model's `run_check` of the whole check, keep only the end of the check's output,
which has the failed assertions.

**One spec, while the model works.** In a step with this check, a model with `full` access can
run one spec by its file's name, before the check runs them all:
`run_check` with `name: "e2e"` and `spec: "page-scroll.spec.mjs"`. The worker runs the check
with `E2E_ONLY` set to that name, outside the model's sandbox, in a check slot, and counts it
as one of the task's 10 runs. The name must be that of a file in `e2e/tests/` of the step's
workspace; anything else is refused before it runs, and isn't counted. The answer says:

- each failed test, with its error and the paths of its screenshots, trace and video under
  `e2e/test-results/`, however large they are. They stay there until browser tests run in that
  worktree again. A screenshot that a spec attached without a file is saved in `attached/` there;
- or that no test failed and the setup did (*Setup failed on this machine, so no test ran*),
  that the spec didn't load, that the run didn't finish, or that it failed without a report, so
  whether tests ran isn't known, with the end of the output.

A spec whose report has a failed test, or an error outside the tests, fails, also when the check
exits with 0.

A pass of one spec never counts as the check's: the worker still runs the check after the
model.

**Doctor.** `proofkin doctor` says whether the check can run on the machine: Node.js, the
browser and the test agent's tools, with the Playwright version the lockfile asks for. It only
checks, and installs nothing.

**By hand, after the release.** To try it, give one of your workers the check, then run
`proofkin checks run alice:proofkin e2e --branch <branch> --profile bob` on a branch that edits a
spec known to fail. The run should show that spec as failed and keep its screenshots, in its
**End-to-end tests** section.

### The performance fixture

The web UI's performance check (#3186) measures the page on a boss with far more than the UX
check's content. Its fixture and live stream are in [e2e/perf/](../e2e/perf) (#3185). The
fixture ([e2e/perf/fixture.mjs](../e2e/perf/fixture.mjs)) starts the UX check's test agent
(`startAgent`'s `prepare` writes its files before the agent starts, and the agent gets its
usual content too, including the running plan whose view opens). It adds about ten times a
busy live boss's data, made from a fixed seed. The fixture and the test page start at noon
UTC on 31 January 2025 (`PROOFKIN_TEST_NOW` overrides this in Unix milliseconds). The test
agent uses the fixture time for retention, so the messages don't expire between runs.
Elapsed times still measure real work:

| What | How many | Notes |
| --- | --- | --- |
| Finished tasks | 500 | most of them plan steps; outputs from a few lines up to 30,000 characters |
| Inbox requests | 1,000 | all triaged, so triage leaves them alone; waiting, read or ignored; some gather several items |
| Stand-in log entries | 500 | 200 are messages waiting in the queue |
| Saved plan runs | 2,000 | over 60 days; none has signed evidence, so each shows as not passed |
| Feed lines | 1,500 | added once the agent runs; the agent keeps the newest 500, as any boss does |
| Lead messages | 2,000 | one session; ten times the 200 a live session keeps, as an older session can have |

The stream ([e2e/perf/stream.mjs](../e2e/perf/stream.mjs)) then sends what a busy boss sends
the open page for 60 seconds, at a steady rate: a progress line each second on each step a
stand-in peer is running, a message the stand-in took every 5 seconds, and an Inbox item every
5 seconds. Its idle mode sends nothing for as long. Both reach the page by the boss's own paths
and events, through routes for tests only under `/api/test/` (`src/ui/perf_hooks.rs`): a build
with the `test-peers` feature serves them only while `PROOFKIN_TEST_PEERS` is set, and, like
the API's other routes, only to the owner's session.

```sh
cargo build --locked --features test-peers
node e2e/perf/fixture.mjs                 # the agent on the fixture, with its link, until Ctrl+C
node e2e/perf/stream.mjs --seconds 60     # the agent on the fixture, streamed to for a minute
node e2e/perf/stream.mjs --idle           # the same, sending nothing
```

Tests: `the_perf_fixture_writes_a_profile_the_boss_reads_whole` and
`the_perf_hooks_add_feed_lines_queue_items_and_inbox_items_through_the_real_paths`
(src/ui/perf_hooks.rs), and
`pushed_progress_reaches_the_agent_on_each_task_its_stand_ins_are_running`
(src/test_peers.rs).

### The performance check

The check ([e2e/perf/perf.spec.mjs](../e2e/perf/perf.spec.mjs), #3185) opens a fresh page in
headless Chromium on the live-shaped fixture (1x, 1440 × 1000), then another on the 10x
fixture (1440 × 900). It measures the cold load and checks the 5,000-element first-view
limit on both. The other measurements are on 10x. The page reports that it is shown
(`document.visibilityState` is `"visible"`), and Chromium doesn't slow its timers, so live
updates run as they do in a tab someone is looking at. Through the DevTools protocol
([e2e/perf/measure.mjs](../e2e/perf/measure.mjs)) it measures:

- **Cold load**: the page opened from its link with nothing cached. Before each load, and not
  measured, a separate page draws the web UI's HTML and CSS without its scripts, and a few lines
  in its fonts, and closes, so the first load doesn't also pay for a newly started browser
  finding the system's fonts. That page asks the agent for nothing, and the measured page still
  does its own layout in full. Just before tracing, the fixture probes `GET /api/state` outside
  the browser until a read sees no refresh at either end and spends no time waiting for one.
  It fails if the boss hasn't settled within 15 seconds. The report shows the time spent
  checking and whether the first probe caught a refresh, even one it waited out (#4152).
  The check counts the API requests and their bytes on the wire, by endpoint, waiting
  for a second of API quiet and at least five seconds after the page shows who you are.
  It times each request through completion,
  or through the response headers for an event stream that stays open. The time
  to first interaction runs from navigation to when the page shows who you are and its
  DOMContentLoaded has run, then past any long task that follows within 5 seconds. It also
  records the longest task.
- **Right after a change (10x)**: the check adds a feed line and, as soon as its event arrives
  on the live stream, reads `GET /api/state` itself, without a page, while the refresh the
  change started still runs. The answer reports the refresh wait as its own number
  (`state_refresh_wait_ms`), so the wait is visible instead of showing up at random in the cold
  load. A read that came too late to wait is tried again with another line, up to five times.
  A separate budget (`after-change-refresh-wait`) warns if that wait alone exceeds **100 ms**,
  the time allowed for a whole API answer, or as not measured if no read waited.
- **Live updates**: 60 seconds with nothing new, then 60 seconds of the stream. For each it
  records API bytes and requests a minute, by endpoint (ids in a path count as `:id`, and an
  open event stream counts the bytes it sent in the window), long tasks, and redraw time a
  minute (script, style, layout and paint).
- **Opening screens**: Settings, the stand-in card, the Inbox, the running plan's view and Lead,
  each opened from the main page once it is quiet. It records requests, bytes, and the time
  until the screen shows and its requests end. The Lead tab, not the cold load, opens the
  newest 20 messages of the fixture's 2,000-message session.
- **Elements**: how many are on the page after each of the above. For the largest count, it
  names the largest parts that have an id.
- **Static files**: whether each of the page's own files came compressed and may be cached
  (fresh with `max-age` or `immutable`, or with an `ETag` or `Last-Modified` to check it again).

A second test opens the live-shaped fixture with 50 more plans of 12 steps each, all running
(#4825). It holds the first view to the same 5,000 elements. Then it maximizes Tasks, so the
cards in view draw the lines between their steps, and for 20 seconds changes two steps of each of
those cards every second, one of which redraws its lines. The budgets `cold-longest-task`,
`live-longest-task` and `elements` judge it with the limits, margins and modes they have for the
rest. Its verdicts are in the test's output and annotations, not in the report.

A long task is a main-thread task over 50 ms. The check names it by the page's functions that
ran it, from the trace's CPU profile, such as `onEvent › renderTasks › el`, and splits its time
into script, style, layout, paint and other.

[e2e/perf/budgets.json](../e2e/perf/budgets.json) sets two cold-load limits on each
fixture (#3688): **100 ms per API request** and **200 ms per main-thread task**. There is
no margin; exactly the limit passes. Missing measurements fail the check on both fixtures,
including a request that failed or is still waiting at the 30-second cap.

For **10x**, "Cold load: slowest API answer" (`cold-slowest-endpoint`) compares each answer's
own time with 100 ms, the limit for the settled steady state. For `GET /api/state` this is the
browser's elapsed time minus the change-refresh wait the boss reports in `state_refresh_wait_ms`.
"Cold load: longest refresh wait" (`cold-refresh-wait`) holds the wait left out to 100 ms of its
own and only warns.
The report shows the slowest total per endpoint. A conditional `304` has no body to report
a wait, so the check counts its full time. Until main's perf runs show the numbers are
steady (the 10x slowest answer under 100 ms and within
15 ms of each other on CI's runners, over main's next five pushes), an own time over the limit
only warns (#4153), with the fixture, endpoint and time in the summary and annotation. A follow-up
issue switches it back to `fail`. The live-shaped (1x) slowest-answer budget (total time) and
`cold-longest-task` on **both** fixtures still fail the job when missed.

The other budgets keep their 10% margin and `warn` mode: cold-load
requests, API data and time to first interaction; API data a minute with nothing new;
longest task during live updates; elements; and uncompressed or uncached static files.

The report goes to `e2e/perf-report/` (or `$PERF_REPORT_DIR`) as `results.json`, with the
measurements (`cold` for 10x, `live_shaped.cold` for 1x and `after_change` for the 10x reads
after a change) and each budget's verdict, and `summary.md`. Both show the settle time before
each cold load. For each `GET /api/state` read in those three they give the total,
own time, refresh wait and whether a refresh was in flight at the read. This can differ
from what the first probe saw. In GitHub Actions the Markdown is also added to the job's
summary. `report.mjs` judges saved results again, for example after a budget changes;
with `--annotate` it also prints a GitHub Actions warning for each missed `warn`
budget (an error for a `fail` one), naming it and by how much it was missed:

```sh
cargo build --locked --features test-peers
cd e2e && npm ci && npx playwright install chromium
npm run perf                              # the check (its project perf): a few minutes
npm run perf:regressions                  # the check's own tests (its project regressions)
node perf/report.mjs perf-report/results.json --budgets perf/budgets.json
```

The check has its own Playwright configuration
([e2e/perf/playwright.config.mjs](../e2e/perf/playwright.config.mjs)), so the UX check's runs
don't start it. It runs alone, with no retries, because a retry would hide a slow first run.

In CI it is the `perf` job of the UX workflow
([.github/workflows/ux.yml](../.github/workflows/ux.yml)). It runs on the pull requests the UX
check's paths take (the web UI and the server's API), on pushes to main, nightly and by hand,
but not on the merge queue's batch branches. It builds the test agent on the bundle a release
serves, runs the check (its project `perf`), and adds its report to the job's summary. Each
missed budget shows as an annotation on the run, and the report's `results.json` and
`summary.md` are uploaded as the `perf-report` artifact, even when a step fails. A missed
`fail` budget or a failure to run the check fails the pull request's workflow. Warnings alone
do not. On other events `continue-on-error` keeps a failure of this job out of the workflow's
result. It runs apart from the UX check's jobs, so it neither waits for them nor holds them up. Nightly and by
hand, the job also runs the check's own tests (its project `regressions`, below). A failure
there only warns, in the annotations and the job's summary.

Test: `the_perf_checks_budgets_miss_only_past_their_margin_and_name_what_is_behind_them`
(tests/ui.rs, which runs tests/perf_budgets.test.cjs). It covers both cold limits down to a
microsecond over, missing answers, event stream setup, judging with the margin, the
report's exit code and annotations, an idle page that reads the whole task list again every 20
seconds, a long task named from a trace, and the longest task of each kind named before a second
of one kind, so many long redraw frames don't hide the task that caused them. The CI job:
`the_perf_check_runs_on_ui_pull_requests_main_and_nightly_and_never_blocks_the_ux_check`
(tests/build_profiles.rs).

The check's own tests run in a real browser on the fixture
([e2e/perf/regressions.spec.mjs](../e2e/perf/regressions.spec.mjs), run with
`npm run perf:regressions`). They leave `ui/` unchanged:

- **Cold loads:** Playwright delays the first `GET /api/state` by 150 ms on 1x and runs
  `blockFirstDraw` for 250 ms on 10x. The shipped budgets must catch both and `report.mjs`
  must exit 1 naming the fixture, request or task, and duration.
- **The whole Inbox read again every 20 seconds** with nothing new. The live idle data budget is
  missed, and the report names `GET /api/inbox` with its bytes a minute.
- **`renderTasks` rebuilding every row of Tasks on each task event** of the live stream. The live
  long task budget is missed, and the report names the long tasks and `renderTasks` behind them.

Each live-update test sets its budget's mode to `fail`, only inside the test, and checks that the check
fails: only that budget fails, and `report.mjs` exits 1 naming the regression. Then it sets the
mode to `warn` and checks that the same regression is reported but the check passes (exit 0).

Each budget has a mode in `budgets.json`, `warn` or `fail`. The budgets start at what the first
phase of the performance redesign delivers, in mode `warn`. As each phase lands, the change that
lands it tightens the budgets it improved to its new numbers and turns their mode to `fail`. A
budget the redesign hasn't reached yet stays a `warn`, so the job shows how far off it is without
blocking anyone.

## Reach the web UI through a Dev Tunnel

To open the web UI from another device over the internet, forward its port with a
private [Microsoft Dev Tunnel](https://learn.microsoft.com/azure/developer/dev-tunnels/)
and allow the tunnel's host name. Two layers then stand between the internet and your
agent: the tunnel, which only your own Microsoft or GitHub account can open, and a GitHub
sign-in at the page, which only the GitHub accounts you allow pass. A leaked address or a
tunnel made public by mistake still meets the sign-in. The page is built to load fast over
such a link: see [Loading fast over a tunnel or a phone
connection](#loading-fast-over-a-tunnel-or-a-phone-connection).

First register a GitHub OAuth app for the sign-in, once per profile (or share one):

1. Open [github.com/settings/applications/new](https://github.com/settings/applications/new)
   (or **Settings** › **Developer settings** › **OAuth Apps** › **New OAuth App**).
2. Give it any name and homepage, and any callback URL, such as `http://127.0.0.1/`: the
   sign-in never redirects, so the tunnel's host name may change.
3. Check **Enable Device Flow** and register it.
4. Copy its **Client ID**. Don't generate a client secret: the sign-in needs none, and asks
   for no scopes.

Then let the agent make and run the tunnel: **Settings** › **Remote access (Dev Tunnel)** in
the web UI on this computer, or `proofkin ui tunnel` on one without a browser:

```powershell
proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   # the app's Client ID
proofkin --name boss --ui --ui-port 7420     # a fixed port, so the tunnel can be hosted again after a restart
winget install Microsoft.devtunnel           # once (brew install --cask devtunnel on macOS; see https://aka.ms/devtunnels/cli)
devtunnel user login -g                      # sign in to Dev Tunnels yourself: Proofkin never does
proofkin ui tunnel setup --profile boss      # a private tunnel to the web UI's port, its host allowed
proofkin ui tunnel start --profile boss      # hosts it and checks it; prints its address
# open https://<the address it prints>/ on the other device and sign in with GitHub
```

- **Ready?** The card (and `proofkin ui tunnel status`) says whether the devtunnel CLI is
  installed and signed in (`devtunnel user show`), with the command that fixes it, and what
  the profile still needs first: a GitHub app (`proofkin ui github-app`) or an account that
  may sign in (`proofkin ui github-users add`). The card opens at once with what the CLI said
  last (for up to a minute), and asks it again in the background: it shows **Checking the
  devtunnel CLI…** until the CLI first answers, and loads again by itself when the answer
  changes. **Check again** asks the CLI at once. `GET /api/tunnel` says when the CLI last
  answered (`state_at_ms`) and whether it is being asked now (`state_refreshing`) (#3180).
- **Set up** runs `devtunnel create` (never with `--allow-anonymous`: the tunnel is private)
  and `devtunnel port create <id> -p <port> --protocol http --host-header unchanged
  --origin-header unchanged` for the web UI's port, then allows the tunnel's host with the
  GitHub sign-in and shows its address. It doesn't host it yet.
- **Start** runs `devtunnel host <id>` as a child process of the agent, starts it again when
  it stops on its own (after 5 seconds, twice as long after each stop, up to 5 minutes), and
  hosts it again whenever the agent starts, until **Stop**. Its output goes to
  `devtunnel-host.log` in the profile's folder. Hosting it again after a restart needs the
  same web UI port, so start the agent with `--ui-port`.
- **Check** goes through the tunnel's relay as another device would, with a connect token
  from `devtunnel token <id> --scopes connect`: the page loads, the API asks for a sign-in,
  MCP is refused, and a live stream opens and carries an event (with a GitHub session made
  for the check and ended after it). It runs on Start and every 10 minutes while the tunnel
  is hosted; the card shows each part of the last result and its time, and the feed says
  when the result changes. The token stays in the agent's memory for the check: it is never
  logged, saved or shown.
- **Replace** is offered when only the live stream fails, as when the relay wedged the
  tunnel's port (see below): it makes a new private tunnel, allows its host, removes the old
  host, stops and deletes the old tunnel, and shows the new address. `proofkin ui tunnel
  replace --yes --profile boss` does the same.
- **Remove** stops the tunnel, removes its host and deletes it (`proofkin ui tunnel remove
  --yes --profile boss`). Replace and Remove ask first, naming the tunnel and host they
  delete; the commands ask for `--yes`.

These actions answer only this computer: the card works at `127.0.0.1` with the agent's
link, and the API (`/api/tunnel…`) refuses every request through an allowed host, a
tunnel's included, with `403`. `proofkin ui tunnel` asks the running agent the same way, so
start the agent first. `PROOFKIN_DEVTUNNEL` in the agent's environment names another
devtunnel program.

To do it by hand instead, or with a tunnel you already have:

```powershell
proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   # the app's Client ID
proofkin --name boss --ui --ui-port 7420     # a fixed port, so the tunnel's host stays the same
devtunnel user login -g                      # sign in to Dev Tunnels with your GitHub account
devtunnel create boss-ui                     # a named tunnel: its address stays the same across restarts
devtunnel port create boss-ui -p 7420 --protocol http --host-header unchanged --origin-header unchanged
devtunnel host boss-ui                       # private: never add --allow-anonymous
proofkin ui hosts add boss-ui-7420.usw2.devtunnels.ms --profile boss   # the address devtunnel host prints
# open https://boss-ui-7420.usw2.devtunnels.ms/ on the other device and sign in with GitHub
```

The port's protocol is `http`: the tunnel's edge is HTTPS, and the agent serves HTTP behind
it. The port must keep the `Host` and `Origin` headers (`--host-header unchanged
--origin-header unchanged`): by default a Dev Tunnel rewrites them to `localhost`, which
would make every tab through it look like one on this computer. The web UI refuses such a
request rather than skip the sign-in: a request that came through a proxy (it has a
`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host` or `X-Real-IP` header) is never this
computer's, and one whose `Host` isn't the host it was forwarded for (`X-Forwarded-Host` or
`Forwarded: host=`), or that names no such host or several that disagree, gets `403` with
a page (JSON `{"error": …}` for the API) saying "This tunnel forwards the page as localhost"
and the command that fixes it. The feed says so once per host, naming the tunnel's host and
never the visitor's address. `proofkin ui hosts add` prints the same command for a
`devtunnels.ms` host. For a tunnel you already made, fix its port and reload the page:

```powershell
devtunnel port update boss-ui -p 7420 --host-header unchanged --origin-header unchanged
```

The page explains why it asks, shows a code and a link to `github.com/login/device`: enter
the code there, approve as the GitHub account the profile uses, and the tab opens by
itself. The agent asks GitHub for the code, polls GitHub until it is entered (at the pace
GitHub asks for), reads which account signed in (`GET /user`, which needs no scope) and
drops GitHub's token: it is never saved, logged or sent to the page. Only these accounts
get in:

- the profile's own github.com account, the one Proofkin uses (a digital worker's owner's);
- accounts you add with `proofkin ui github-users add <LOGIN> --profile boss`.
  `proofkin ui github-users remove <LOGIN>` takes one away again, signing out its tabs
  within seconds, and `proofkin ui github-users list` shows the accounts.

`proofkin ui github-app --profile boss` prints the client ID, and `--clear` removes it. A
running agent picks up each change within seconds.

Any other account is refused, and the feed names it with the command that would allow it.
After a refusal new sign-ins wait 30 seconds, twice as long after each one more, up to 15
minutes. A GitHub sign-in lasts until its tab closes, 12 hours at most, and opens only the
host it was made at. There the agent's link opens nothing, and without a client ID nothing
does: the page says how to set one up. To have a host take the link alone instead, as on
this computer, add it with `--no-github-sign-in` (for example a private tunnel whose edge
already checks who you are) and open the link that
`proofkin open --print --host <HOST> --profile boss` prints (`https://<HOST>/#t=…`).
`proofkin ui hosts list` and **This agent** › **Web UI** say which hosts need the GitHub
sign-in and which take the link alone; adding a host again with or without
`--no-github-sign-in` switches it.

The page's live updates open at once through the tunnel too: every live stream sends a first
message as soon as it opens (the comment `: open` and `retry: 3000`), so the tunnel, which
holds a response's headers until its first body chunk, passes them on without waiting for
the first event.

The page doesn't depend on the live stream to show what's there: it loads the state as it
starts. If the stream hasn't opened within 5 seconds, or sends nothing for 30 seconds (two
periods of the `keepalive` event it sends every 15 seconds while nothing happens), the status
pill at the top says **Live updates delayed: refreshing every 10 s**: the page reads the
state every 10 seconds while the tab is shown (not while it's hidden), and tries a new stream
every 30 seconds. Once one opens, the refreshing stops and the pill shows the network again.

If the page keeps saying **Live updates delayed**, the tunnel's port may be wedged: a Dev
Tunnels relay can stop passing one port's streams on while the agent answers them at once
([microsoft/dev-tunnels#518](https://github.com/microsoft/dev-tunnels/issues/518)); restarting
`devtunnel host`, re-creating the port or changing its timeout didn't help. To check, open
the browser's developer tools on the tab (**Network**): its `GET /api/state` requests answer,
but `GET /api/events` stays pending with no response headers. A tunnel the agent set up
checks this itself: its check then passes the page, the sign-in and MCP but not the live
stream, the feed says the relay wedged its port, and the card offers **Replace**
(`proofkin ui tunnel replace --yes --profile boss`). For a tunnel made by hand, the fix is a
new tunnel, or a new port on it, then the new host in and the old one out:

```powershell
devtunnel create boss-ui-2
devtunnel port create boss-ui-2 -p 7420 --protocol http --host-header unchanged --origin-header unchanged
devtunnel host boss-ui-2
proofkin ui hosts add boss-ui-2-7420.usw2.devtunnels.ms --profile boss     # the new address
proofkin ui hosts remove boss-ui-7420.usw2.devtunnels.ms --profile boss    # the wedged one
```

**Each shown tab uses about 5 to 7 KB/s** of the tunnel's traffic (its live stream carries
every event; a hidden tab closes its stream, #2020), and Dev Tunnels allows 5 GB a month per
user: a tab shown all the time uses that up in about 11 days. Close tabs you don't use. A relay may never tell the agent that a
tab went away, so the agent ends each of the page's live streams after 10 minutes (other
agents' A2A streams too, which subscribe again) and an open page opens it again at once and
reloads the state, missing no change: a stream whose tab is gone stops within those 10
minutes. `PROOFKIN_UI_STREAM_SECS` in the agent's environment changes that lifetime, in
seconds.

Use it safely:

- **Keep the tunnel private**: sign in with `devtunnel user login -g` (or `devtunnel user
  login` for a Microsoft account) and host it without access options, so only your account
  can open it. Never host it with `--allow-anonymous`: then anyone with the address reaches
  the page, and only the GitHub sign-in (or, with `--no-github-sign-in`, the link token)
  stands in their way.
- **Enter this code only for a sign-in you started yourself, on this device.** Anyone
  who gets you to enter their code at GitHub signs in to this agent as you. If you see
  `@login signed in to the web UI with GitHub at <host>` in the feed for a sign-in you
  didn't make, use `proofkin ui hosts remove <HOST> --profile boss` to block access
  at that host.
- **The link token rotates** each time the agent restarts: at a host added with
  `--no-github-sign-in`, print the link again with `proofkin open --print --host …`. Tabs
  already signed in stay signed in.
- **Sign out every tab** with `proofkin open --sign-out --profile boss`, for example after
  using a device you don't own. GitHub sign-ins end too.
- **Sign out one device** from any device still signed in: **Settings** › **Remote access**
  › **Signed-in devices** lists each one (a name from its browser, such as *Edge on
  Windows*, how it signed in, when it was first and last seen, and *This device* on the one
  you use). Each browser tab signs in on its own, so it is its own row. **Revoke** on a row
  signs that device out, and **Revoke all others** signs out every device but this one, this
  browser's other tabs included; each asks first, as it can't be undone, and the list then shows
  what the agent says is left. The API is the same: `GET /api/devices` lists them,
  `DELETE /api/devices/<id>` signs one out and `POST /api/devices/revoke-others` signs out
  all but the one asking. Either takes effect at once: the device's next request is refused
  and its open live stream closes.
- **Remove the host when you're done**: **Remove** on the Remote access card or
  `proofkin ui tunnel remove --yes --profile boss` for a tunnel the agent set up; otherwise
  `proofkin ui hosts remove abc123-7420.usw2.devtunnels.ms
  --profile boss`, or **Remove** next to it under **This agent** › **Web UI**.
  `proofkin ui hosts list --profile boss` shows the hosts allowed.

Each host is one exact name, saved with the profile: no wildcards, IP addresses or ranges,
and a port only if you give one (then only requests naming that port match). Case doesn't
matter. A running agent picks up a change within seconds. Every other host is still
refused. The UI still listens on `127.0.0.1` only (unless started with `--ui-listen` in a
container), and every tab still needs its own
sign-in. MCP, A2A and the [agent card](connect-other-agents.md#connect-other-agents-mcp-and-a2a)
never answer at these hosts, nor to any
request a proxy forwarded. While a
host is allowed, **This agent** › **Web UI** shows it, and the feed says so when the agent
starts. For `forbidden host` and the other refusals at a remote host, see
[Reaching the web UI remotely](troubleshooting.md#reaching-the-web-ui-remotely).

## Loading fast over a tunnel or a phone connection

Through a Dev Tunnel, remote access or a phone, what the page downloads is most of the
wait ([#3183](https://github.com/mcbelton/proofkin/issues/3183)). The web UI keeps it small
in five ways, with no setting to turn on:

- **Compression.** Every text response, the API's JSON and the static files alike, is sent
  with brotli or gzip when the browser's `Accept-Encoding` allows it, and the response says
  so in `Content-Encoding`. Very small responses are sent as they are, as compressing them
  saves nothing. Repetitive text such as the scripts and the lists shrinks to a fraction
  of its size.
- **Caching of versioned files.** The page asks for its scripts and styles with the
  release's version in the address (`/app.js?v=<version>`), so a file with a version is
  never different under the same address: it is sent with `Cache-Control: public,
  max-age=31536000, immutable`, and a browser that has it doesn't ask again, so a repeat
  visit downloads about none of the static files. `index.html` (the page at `/`) has no
  version in its address, so it says `Cache-Control: no-cache`: the browser checks it each
  time, and after an upgrade it gets the new page at once, which asks for the new release's
  files.
- **`ETag` and `304` on the API's lists.** A list response, such as the state or a list of
  tasks, carries an `ETag`. A request that sends it back in `If-None-Match` while nothing
  has changed gets `304 Not Modified` with no body, so a page that reads a list again
  downloads only the headers. The Inbox and the stand-in's log, queue and digest go
  further: they answer `?since=<version>` with only what changed
  ([below](#changes-drive-the-updates-not-a-timer)).
- **Scripts bundled and minified.** The page's script is many files in `ui/` and `ui/app/`
  (52 static files, about 3.6 MB, before this). The release workflow
  (`.github/workflows/release.yml`) bundles and minifies them with
  [esbuild](https://esbuild.github.io), so a first load makes a few requests, and a first
  load of the page transfers at most 1 MB of static files (compressed): the bundling fails
  the release, and every pull request's CI, when the bundles and the other files the page
  loads would send more. A source map sits
  beside each bundle, so the browser's developer tools still show the original files and
  lines. A development build (`cargo build` or `cargo run` from this tree, without
  esbuild) serves the source files as they are, and works without Node: compressed, they
  send about 1 MB of their 4 MB.

To check it, open the browser's developer tools on the tab (**Network**): the static files
show `br` or `gzip` under **Content-Encoding** and, on a repeat visit, come from the cache
(`(memory cache)` or `(disk cache)`); the list requests show `304` while nothing changes.
The live stream (`/api/events`) is never cached: it carries each event as it happens.

### Changes drive the updates, not a timer

([#3181](https://github.com/mcbelton/proofkin/issues/3181).) The page used to read the
whole Inbox and the stand-in log, queue and digest again every 20 seconds, whether anything
had changed or not: about 27 requests and 1 MB a minute on a shown page with nothing new.
Now the live stream says what changed, and the page reads only that.

- **Each collection has a version.** The Inbox (`GET /api/inbox`) and the stand-in's log
  (`GET /api/standin/log`), queue (`GET /api/standin/queue`) and digest
  (`GET /api/standin/digest`) each carry a version that goes up when the collection
  changes. The answer says its version, and the `ETag` is made from it.
- **`?since=<version>` answers only what changed.** `GET` with `?since=` and the version the
  page has answers the items **added**, **changed** and **removed** since then, and the
  collection's new version, not the whole collection. Without `since`, it answers the whole
  collection, as before.
- **`304 Not Modified` when nothing changed.** A request that sends the `ETag` it was given
  in `If-None-Match` while the collection is the same gets `304 Not Modified` with no body.
- **An event says what changed.** When one of these collections changes, `/api/events`
  sends an event that names the collection, its new version and the items that changed
  (each item's ID and kind). A new stand-in question is one event for each collection it
  changes (the log, and the queue when it waits for you), and the page reads only those
  collections, with the changes since its version, and shows the question on its card: it
  moves about one item's data, not the whole collection. A read that finds nothing changed
  (a `304`) draws nothing again. What the Inbox's handlers did (their runs and follows, read
  with the Inbox) moves the Inbox's version too, with no request listed, so a proposal that
  waits for your sign-off shows at once.
- **No 20-second re-read.** The page doesn't read these collections on a timer. An idle
  shown page, with nothing changing, makes no request for the Inbox or the stand-in log,
  queue or digest, and reads under 50 KB a minute of API data in all.
- **Rarely changing panels** (health, invites and ops) are read again on their own event,
  whether or not their card is shown, since the ops answer also draws the Knowledge card and
  the Health header's incident count. With no event, the page reads them at most every 5
  minutes, and only while their card is shown. A hidden tab reads none of them: its stream is
  closed.
- **A reconnect asks only for what changed.** When the stream opens again, such as after a
  tab was hidden, an error or 5 minutes away, the page sends each collection's version it has
  with `?since=` (or its `ETag`) and reads one answer per collection: the changes since, or
  `304 Not Modified` where nothing changed. It doesn't read everything again. A version the
  agent no longer knows, such as after an agent restart, gets the whole collection once.
  Versions never repeat or go back: the agent keeps each collection's version in its profile
  (`collection-versions/`) and starts after the last one across restarts, whatever the clock
  says. A page too slow to keep up with the events is told to reconnect at once, and reads
  what changed then. An event that comes while the page's first read of a collection runs is
  not lost: once that read ends, the page reads the changes since its answer. A read an event
  makes that fails is tried again a few times, after longer each time.

- **Long lists come in pages.** ([#3182](https://github.com/mcbelton/proofkin/issues/3182),
  [#3505](https://github.com/mcbelton/proofkin/issues/3505).)
  The Inbox, the stand-in log and its queue, and a Lead conversation's messages also answer a
  page at a time, filtered and searched on the agent: `limit` (30 by default, 100 at most),
  `cursor` (the last page's `next`), `q` and each list's filters. Each item is its row's
  summary, and one item's read (`GET /api/inbox/requests/{id}`, `/api/standin/log/{id}`,
  `/api/standin/queue/{id}`, `/api/develop/sessions/{id}/messages/{at}`) gives the rest.
  `GET /api/state`'s tasks are summaries too, and the stand-in's digest comes as one
  ([below](#state-tasks-and-the-digest-as-summaries)). A page's `ETag` names its query, and `?since=` with a page's query answers the
  filtered list's changes, or its first page when more changed than a page holds. Without
  these parameters, each answers as before ([Inbox](inbox.md#the-web-uis-api),
  [stand-in](stand-in.md), and [the contract every paged list shares](#long-lists-by-pages)).

- **Each endpoint is read once per load.** ([#3182](https://github.com/mcbelton/proofkin/issues/3182).)
  As the page opens, and each time it loads again, its parts read what they show together:
  two parts that need the same endpoint share one request. A change the page makes, or an
  event that makes it read something again, ends the sharing, so what is read after it is
  new. Opening **Skills** ends it for the skills list alone. The stream's first message, `opened`, gives the number of the last event sent before
  it (`seq`). A page whose state is as new as that number (the `seq` of `GET /api/state`, or
  the last event it heard) missed nothing, and reads nothing again as the stream opens, but
  the private chat's catch-up; a "Reconnecting…" banner and the "Last seen" stamps of a lost
  stream clear all the same. Otherwise it loads again, once. An agent that restarts numbers
  its events on from the time it started, so a page always loads again after a restart.
  `GET /api/state` carries only what the page needs at start: the feed's newest page (above)
  and no longer each machine's history or the agent's clock, which come with the `peers`
  event that changes them.

To check it, open the browser's developer tools on a shown tab (**Network**) and leave it
alone for a minute: there are no requests for `/api/inbox` or `/api/standin/…`. Then
reconnect: each collection shows one request with `?since=`, and `304` where nothing
changed.

### Long lists by pages

([#3182](https://github.com/mcbelton/proofkin/issues/3182).) The server answers the long
lists a page at a time, newest first, searched and filtered on the server, each item a
summary of what the list draws, with a separate read for an item whole. Every paged list
takes the same parameters and answers the same fields:

- `limit`: how many items a page has, 30 if not given, at most 100 (the evidence runs: 20
  and 200, as before). 0 or a value that isn't a whole number gets `400`.
- `cursor`: the next page, as the last page's `next` gave it. A cursor the agent didn't give
  gets `400`. The evidence runs also take it as `before`, its name before these pages.
- `q`: a search. An item has every word, case aside, in the fields its list searches.
- The list's filters, each a comma-separated list of the values to keep. An unknown value
  gets `400`.

A page answers its items with `total` (how many the filters and the search keep), `next`
(`null` on the last page) and `limit`. A refused parameter gets `400` with
`{"error": ..., "field": ...}` naming it (the evidence runs' gets only `error`, as before).
For a list that is a collection (the Inbox, the stand-in log and queue, and the feed), the
page is its `items`, with `full: true`. Asked `?since=<version>` with a page's query, it
answers what was `added`, `changed` and `removed` in the whole filtered list since then, with
`total`. If more than `limit` of the items the filters keep changed, or the agent no longer
knows that version, it answers the first page whole (`full: true`). `since` and `cursor`
together get `400`. A page's `ETag` names the version and the query
(`W/"<collection>-<version>-<query>"`), so the same page asked again while the list is the
same gets `304 Not Modified`, and another page doesn't.

- **Evidence runs.** `GET /api/runs?limit=N` answers rows of what a run's card shows, with
  `total`, `next`, `limit` and the runs index's `version`
  (see [`GET /api/runs`](runs-and-audit-search.md#get-apiruns)). `GET /api/runs/{id}` reads
  a run whole, without the resume preview: **Resume…** reads that with
  `GET /api/runs/{id}/resume-preview` when it opens ([Resume…](#web-ui-resume)).
- **Activity feed.** `GET /api/feed` answers the feed's newest items, newest first. `q` looks
  in an item's text and sender. The filters are `kind` (`system` or `chat`) and `level`
  (`info`, `warn`, `error`, `task`, `join` or `leave`). Asked for none of the parameters, it
  answers its first page: it has no whole answer. The answer also has `version`. The feed is
  a collection, as the Inbox is ([above](#changes-drive-the-updates-not-a-timer)). An item
  added moves its version, and so does an item dropped as the feed keeps its newest 500. The
  `feed` event on `/api/events` gives that version with the new item. A refusal notice
  dropped as its peer is ignored moves the version too, and a `collection` event named
  `feed` lists it as removed. The feed is kept in memory, so after a restart a version from
  before it gets the newest page whole. `GET /api/state` carries the same newest page, oldest
  first, with its `feed_page` (`version`, `total`, `next`, `limit`); the page reads the items
  before it with `GET /api/feed?cursor=` as you click **Show more** at the feed's top, or
  scroll up to it.
- **A lead session's conversation.** `GET /api/develop/sessions/{id}` with `limit`, `cursor`
  or `q` (words of a message's text) answers the session with a page of its messages, newest
  first. Each message has its place in the session (`at`), its text cut at 1,000 characters
  (`cut: true` when it was), its tool calls and events counted (`tool_calls`,
  `failed_tool_calls`, `event_count`) rather than listed, and a request for approval without
  its `arguments` unless it waits for you (`arguments_left_out: true`). Its time, model,
  usage and cost are as they are. Its attachments and images are left out, and only their
  counts stay. `GET /api/develop/sessions/{id}/messages/{at}` answers message `at` whole: its
  full text, its attachments, and the links to its images, or `404`. The page reads it once,
  when the message opens.
- **The stand-in's queue.** `GET /api/standin/queue` takes `limit` and `cursor` as the other
  lists do. `GET /api/standin/queue/{id}` reads one item's details on their own, formatting
  only that item.

A request with none of these parameters to the Inbox, the stand-in log or queue,
`GET /api/runs` or `GET /api/develop/sessions/{id}` answers as it did before these pages.

### State, tasks and the digest as summaries

([#3505](https://github.com/mcbelton/proofkin/issues/3505).)

- **`GET /api/state`'s tasks are summaries.** Each task is what its card shows: its id, title,
  state, times, the peer and folder, and the counts the card displays. A plan step keeps what
  the plan's graph, table and Timeline draw from its step card (its model and effort, waits,
  checks, failure and where it was placed). A failed or cancelled task says why it stopped in
  `reason`, its output's first line cut at 200 characters, which the plan's graph and its
  "Cancelled by …" or "Earlier, … was cancelled by …" line use. A step keeps its activity log's
  latest 3 events, which its card shows (`card.activity.latest`). When the newest round
  reports `ci_rustc`, the summary also keeps that round's CI version, comparison, peer, start time and
  last check reporting rustc, so **Needs you** can explain a mismatch. A task's
  **output and prompt** and a step's activity log by round and attempt are left out, and are
  read when the task opens, or its **Activity…** dialog does, with `GET /api/tasks/{id}`, which
  needs the page's token as the rest of the API does. The page reads it once per opening, and
  the open dialog again as the latest events change. With
  500 tasks in the performance fixture, the summaries weigh under 300 KB. On refresh the
  page sends `?since=` and the last `ETag`. It merges added and changed summaries and
  removes tasks by numeric ID. An unchanged state answers `304 Not Modified`
  ([above](#changes-drive-the-updates-not-a-timer)).
- **A failed command's line in a step's Activity says why**
  ([#4447](https://github.com/mcbelton/proofkin/issues/4447)). A shell call that failed or
  was refused keeps the first lines of the tool's error. A command that exited non-zero keeps
  its exit code and the last 30 lines of its output, at most 4 KB. Both keep the whole command,
  at most 4 KB, which shows in a tooltip on the line. In the **Activity…** dialog, open the
  failed line to read the command and its error or last output. All of it is redacted as the
  activity log is, and bounded at 32 KB per attempt, which its newest failed commands keep: an
  older failed line then shows only its text, as a line from an older peer does. The state's
  summaries leave all of this out: the dialog reads it with the task. The whole output stays in
  the session log on the peer's machine, and the dialog doesn't read it.
  Where the Copilot runtime guessed that its sandbox blocked the command, its text is left out
  ([#4915](https://github.com/mcbelton/proofkin/issues/4915)). If the command's own output
  says what was blocked, the line does too: *The sandbox has no network: couldn't reach
  example.com*, *The sandbox blocks sockets on this computer*, or *The sandbox blocks this
  path:* and the path. Otherwise it says only that the command failed.
  Each attempt's one-line summary in the dialog counts its failed commands by these reasons, a
  missing permission (a blocked path) first: *6 commands (5 failed: 1 missing permission, 1 no
  network, 1 blocked socket, 2 ordinary failures)*. A failed line without a reason, as an older
  record's, counts as an ordinary failure. If all are ordinary, it says only how many failed.
- **`counts.needs_you` counts what needs you, Inbox requests included.** The Tasks pane's
  head shows it while the pane is collapsed. Inbox change events carry the new Inbox count
  so the page doesn't have to read the list. A request waiting for both an answer and an
  action's sign-off counts once. The lessons pull requests that wait for you to pick a worker
  come in the state too, as `lessons_need_you`, and in an event when they change, so the page
  reads `/api/lessons/pulls` only while Settings shows it (#3995).
- **The stand-in's digest comes as a summary.** `GET /api/standin/digest?summary=1` answers
  the digest's summary, and `GET /api/standin/digest` without it answers its details as
  before. The two have their own `ETag`s, and both keep the digest's versions and deltas.

### The page reads only what shows

([#3182](https://github.com/mcbelton/proofkin/issues/3182).) The page doesn't read a list
that is hidden, and reads long lists a page at a time:

- **A hidden list waits.** While the Tasks pane is collapsed (or another pane shows on a
  phone, or Settings covers it), the page reads none of its evidence runs, and while the
  Inbox page isn't showing it reads none of the Inbox's lists. When the pane or the Inbox page
  opens, it reads each of them once, with the latest. On a phone, which shows one pane at
  a time, a pane collapsed on a wider screen reads its lists when its tab shows it. The
  stand-in's card in **Settings › Stand-in** reads its log, queue and digest only while
  Settings shows it and it is scrolled into view. **Settings › Data and retention**
  shares the stand-in's settings with that card for its retention row, without loading
  the log, queue or digest.
- **Pages, searched on the agent.** The stand-in's **Messages** list reads its log 20 rows at
  a time, each row a summary, and shows the log's total. **Show N more** and **Next** past the
  last row read read its next page. A search or a decision filter asks the agent, which
  searches the whole log, so what matches counts every message, not only the rows read.
- **A message is read in full once.** Opening a message in the reading pane reads it whole
  (`GET /api/standin/log/{id}`) once and keeps it. Opening it again, or going back to it with
  **Previous**, reads nothing. When an event says its row changed, the page reads it again.
- **Updates apply to every page read.** The `?since=` changes of the log apply to all the
  pages already read, not only the first.
- **The Inbox reads its first 50 requests.** The Inbox page reads `GET /api/inbox?limit=50`
  only as it opens (`#inbox`, [#3523](https://github.com/mcbelton/proofkin/issues/3523)),
  each request as its row's summary, those waiting first. When it has drawn every request it
  read and the agent has more, **Show more** reads the next page by its cursor; it says
  "Reading…" meanwhile, and why it failed under it. Opening a request reads it whole
  (`GET /api/inbox/requests/{id}`) once, and again only when its row changes. A read that
  fails says so on the row, in the agent's words, and is tried again when the row is opened
  again.
- **Needs you counts the Inbox beyond the rows read.** A request whose Inbox action waits for
  your sign-off or a practice draft's grade is read whole and added to the list, even when it
  is past the pages read. Waiting requests past those pages show in **Needs you** as one item,
  "N more Inbox requests", which opens the Inbox page, and count in its total. The Tasks pane's
  one line for the Inbox, and its head while the pane is collapsed, never read the Inbox: the
  count is the agent's `counts.needs_you`, which includes the Inbox's requests, or
  `GET /api/inbox/counts` for the line's own number of requests waiting. Only what the
  Inbox's handlers did (`GET /api/inbox/runs`) and the requests they wait on are read.
- **Settings reads one section at a time.** ([#3536](https://github.com/mcbelton/proofkin/issues/3536).)
  `#settings` opens **This agent**. A link such as `#settings/github` opens its section
  directly, and one such as `#settings/agent/delegate` opens that setting's card in it.
  When a search shows several sections, each loads as it scrolls into view.
  **Modified only** also reads the checks and Inbox policies it needs to filter the cards.
  Moving between sections shares pending reads and their answers until you leave Settings;
  live updates still refresh changed settings. The plan switches and agent limits share
  `GET /api/plans/settings`, checked against its ETag on later reads. Saving still uses
  the individual setting's endpoint. The GitHub card's Inbox settings (`GET /api/inbox/repos`)
  and task branch status reads wait for the card. They are read again when a repository is
  linked, unlinked or connected to another account, and the branch status again every
  5 minutes and on reconnect, since no event says a pull request opened, closed or merged.
  The main page already reads GitHub, Tracker, Work IQ and digital workers for its own
  controls.
- **Get started waits for the agent.** An agent just started answers `/api/start` before it
  has worked its steps out. The page then reads them again when the agent's `start` event says
  they are ready, or after 5 seconds if that event came before the page's stream opened, not
  every 300 ms.

To check it, open the browser's developer tools on the tab (**Network**), collapse the Tasks
pane and reload: there are no requests for `/api/inbox?limit=50` or `/api/runs` until you open
the Inbox's page and the pane. Then open a stand-in message twice: `/api/standin/log/<id>` shows once.

### Lists and their pages

The lists, what a page of each is, and where its items are read whole:

| List | A page | One item whole | Search and filters |
| --- | --- | --- | --- |
| Inbox | `GET /api/inbox?limit=` | `GET /api/inbox/requests/{id}` | `q`; `state`, `snoozed`, `ask`, `verdict`, `kind`, `repo`, `source`, `grade` ([Inbox](inbox.md#the-web-uis-api)) |
| Stand-in log | `GET /api/standin/log?limit=` | `GET /api/standin/log/{id}` | `q`; `decision` |
| Stand-in queue | `GET /api/standin/queue?limit=&cursor=` | `GET /api/standin/queue/{id}` | `q`; `decision`, `list` (`waiting` or `reactions`) |
| Stand-in digest | `GET /api/standin/digest?summary=1` (not paged) | `GET /api/standin/digest` | none |
| Tasks | `tasks` in `GET /api/state` (summaries, not paged) | `GET /api/tasks/{id}` | none |
| Evidence runs | `GET /api/runs?limit=` | `GET /api/runs/{id}` | `q`; `verdict`, `plan`, `since`, `until`; `cursor` (or `before`) ([runs](runs-and-audit-search.md#get-apiruns)) |
| Activity feed | `GET /api/feed` | none: an item is already whole | `q`; `kind`, `level` |
| A lead session's conversation | `GET /api/develop/sessions/{id}?limit=&cursor=` | `GET /api/develop/sessions/{id}/messages/{at}` | `q` |

A page's item is a **summary**: what its row draws, such as a request's headline, its
sender and its state, or a stand-in entry's one-line `preview` of at most 200 characters. What
only a detail view uses is left out: the Inbox request's text, places, references, grades,
context and triage's reasons; the stand-in question's HTML, its reasons, the model's use and
the drafts; a run's step outcomes; a conversation's tool calls and events, its attachments and
images, and the whole text of a long message; a task's output and prompt. These are one read away, when the item is opened, in the endpoint under
**One item whole**; the Inbox and stand-in reads have their own `ETag`, so opening the same
item again while it is the same gets `304 Not Modified`. A search and the filters run on the
agent over the whole
list, not over the page the browser holds, and `total` says how many items they keep.

### Reading only what is on screen

([#3182](https://github.com/mcbelton/proofkin/issues/3182),
[#3505](https://github.com/mcbelton/proofkin/issues/3505).) The aim is that the page reads
only what the owner sees, so that a first view takes few requests and little data however long
the lists grow: at most 15 API requests and 300 KB, interactive within 1.5 s, at today's
volume and at 10 times it (a boss with 500 finished tasks, 1,000 Inbox requests, 500 stand-in
messages, 2,000 runs and a 2,000-message Lead conversation). The rules the page follows:

- **A part that isn't shown reads nothing.** A collapsed pane, a closed dialog and a card out
  of view make no request. With the tasks pane collapsed, there is no request for the
  stand-in's log, queue or digest, or the runs until it is opened, and the Inbox's list is
  read only while the Inbox page shows. The health, schedules,
  ideas, skills and evidence runs cards are read as they scroll into view (the schedules also
  once **Get started** shows, whose **Set up more** says whether any is set up). When a list is
  opened, it reads its first page with `total`: the Inbox 50 requests, the stand-in's
  messages 20 and the feed 30 (in `/api/state`), each with a **Show more** that sends the
  page's `next` as `cursor` (the feed also reads its next page as it is scrolled to its top).
- **Search and filters go to the agent** for the stand-in's messages and the Inbox: the page
  sends what the owner typed as `q` and the decision chosen, or the Inbox's **State**,
  **Source**, **Kind** and **Grade** chips as their filters, and shows the answer's `total`;
  **Show more** then follows that query's `next`. What the agent can't search, such as an
  Inbox find's `since:`, is matched in the page among the requests found.
- **An item is read whole once, when opened.** Opening a stand-in message reads
  `GET /api/standin/log/{id}` once, a stand-in queue item `GET /api/standin/queue/{id}`, an
  Inbox request `GET /api/inbox/requests/{id}`, a task `GET /api/tasks/{id}` (its output and
  prompt), and a Lead message `GET /api/develop/sessions/{id}/messages/{at}`, offered by its
  **Show message** only where its summary leaves something out: the rest of its text, its tool
  calls, events, images or attachments, or its request's arguments.
- **No endpoint is read twice in one load.** The page shares one read between the parts that
  need the same answer, such as `/api/skills`, instead of each asking
  ([above](#changes-drive-the-updates-not-a-timer)).
- **`/api/state` keeps to what the page draws at start.** It carries the feed's newest page,
  not the whole feed, and no longer each machine's history, which the `peers` event brings.
  Its tasks are summaries, without their output and prompt
  ([above](#state-tasks-and-the-digest-as-summaries)), so it stays small with the 500 tasks
  the agent keeps. The live stream (`/api/events`) and `?since=<version>` then keep what is
  shown current ([above](#changes-drive-the-updates-not-a-timer)).
- **Evidence runs read one page.** Scrolling the card into view reads `GET /api/runs?limit=20`
  once, without reading all the runs first. The run links still come with `/api/state`.
  When runs change while the card shows, `&lists=true` refreshes the links with the page.
  Both also say which runs of stopped steps are saved (`saved_runs`), so a failed step's
  Try again doesn't wait for that run's page. Performance asks
  `GET /api/runs/stats?saved=true`, whose `saved_runs` gives the title of each saved run it
  lists or says one resumes, for its evidence links.
- **Lead and the stand-in read pages and summaries.** A Lead conversation's newest messages
  come first, in pages of `limit` with `cursor` for the earlier ones. A change's answer
  (a message sent, a cancel, a new mode) has the whole conversation: the open page keeps its
  messages and is read again. The stand-in's queue
  comes in pages, and its digest as a summary, each with its details read when opened.

The budget for the first view is **15 requests and 300 KB, at today's volume and at 10
times it, with finished tasks in the fixture** (56 at today's volume, 500 at ten times it,
each with its output) **and no endpoint read twice in one load**.

Two tests in `tests/ui.rs` hold the first view to this budget,
`the_first_view_keeps_its_load_budget_at_todays_volume` and
`the_first_view_keeps_its_load_budget_at_ten_times_todays_volume`. Each writes the performance
fixture ([e2e/perf/fixture.mjs](../e2e/perf/fixture.mjs) `--scale 1` or `--scale 10`) into a
new boss and starts its web UI. The whole-page tests pass `PROOFKIN_TEST_NOW=1738324800000`
(noon UTC, 31 January 2025) to the fixture, the page and the agent
([#3612](https://github.com/mcbelton/proofkin/issues/3612)). The Rust harness sets the clock
on its own test UI only. The standalone agent ignores the setting unless built with
`test-peers` and running with stand-in peers on the local network, with both listeners on
loopback. The page advances its own timers explicitly. The load budgets still measure real
elapsed time. `tests/load-budget.test.cjs` loads the whole page against the test agent
with the stream opened as the agent opens it. It counts uncompressed response bodies and
checks for duplicate GETs by path, even with different queries. The whole-page tests also
check the exact 11 first reads, task groups and cards, and document element count at each
volume, so crossing midnight on the test machine can't silently change what they measure
([#3612](https://github.com/mcbelton/proofkin/issues/3612)).

At both volumes, `tests/task-rows.test.cjs` also checks the **5,000-element** limit after
startup ([#3184](https://github.com/mcbelton/proofkin/issues/3184),
[#3595](https://github.com/mcbelton/proofkin/issues/3595)). It adds the fixture's peers and
newest feed page to the initial state and counts the whole document, including hidden elements
but not detached template contents. It checks separately that closed dialogs and Settings
have no bodies built yet, and verifies that adding hidden elements to reach 5,001 fails.
The Chromium performance check also counts the first view at both volumes with
`document.getElementsByTagName("*").length`. The 5,000 limit for that view is strict,
separate from the report's peak across screens.

At ten times the volume, `tests/task-rows.test.cjs` also sends a running task 15 progress events
and checks each one's draw in Tasks:

- **Exact in every run:** an event makes one card and puts one new card in the list. Every other
  card stays the same element. Twice the cards fails, however fast they are drawn.
- **Time, with `PROOFKIN_STRICT_LOAD_BUDGET` set**, as in CI's `latency` job: the median of the
  15 draws is at most **twice the runner's own time**
  ([#5269](https://github.com/mcbelton/proofkin/issues/5269)). That is the median of 15 rounds of
  fixed work, timed in the same process just before the draws: making, filling and searching
  2,000 rows of the test's stand-in elements, which never go on the page and call none of its
  code, so a slower page doesn't raise its own limit.
- **Time, without it:** the median is at most 50 ms, whatever the runner's time.

The limit was a fixed 5 ms, which the same page missed in about one CI run in ten, by the
runner's speed. In 15 runs of one page on a 16-core Windows machine (Node 26), five each idle,
with every core busy and held to two cores, the spread was:

| Measure | Lowest | Highest | Standard deviation / mean |
| --- | ---: | ---: | ---: |
| Median draw | 3.38 ms | 14.77 ms | 0.53 |
| Third fastest draw | 2.82 ms | 11.35 ms | 0.52 |
| Median draw / runner's time | 0.86 | 1.45 | 0.14 |

So the limit goes by the runner's time, not by the third fastest draw. Twice leaves room over the
highest ratio, and a draw that takes twice as long as the usual 1.14 or so still fails. Work on
400 rows, under 1 ms, was too short to tell the speed.

The test prints the median draw, the runner's time, the limit and all 15 draws, fastest first,
also when the time fails. If both times are high, the runner was slow. If only the draw is, look
at the page. A few slow draws at the end of the list are pauses, which the median leaves out. To
look at the limit again, compare the two medians over several CI runs of the same page.
`tests/task-draw-budget.test.cjs` checks the calculation (`tests/task-draw-budget.cjs`) with
given times.

After measuring the first view, `tests/load-budget.test.cjs` opens the relevant tabs and simulates scrolling
each card into view by notifying the page's observers. The first reads of Tasks, Needs you
and the Lead session list already counted in the first view count toward their own limits
too. Opening Lead reuses that list. The Inbox's page reads nothing until it opens: the test
opens `#inbox` and counts what it reads then
([#3523](https://github.com/mcbelton/proofkin/issues/3523)).

| Card | At most this many requests | At most this many bytes | Included |
| --- | ---: | ---: | --- |
| Tasks | 1 | 265,000 | All of `/api/state` |
| Needs you | 1 | 20,000 | What the Inbox's handlers did (`/api/inbox/runs`), for the sign-offs it lists |
| Inbox page | 4 | 40,000 | First 50 requests, actions, runs and follows, as the page opens |
| Evidence runs | 2 | 30,000 | First 20 runs and the audit log that loads alongside them |
| Lead | 3 | 30,000 | Sessions, settings and the newest 20 messages |
| Stand-in | 4 | 40,000 | Settings, first 20 queue and log entries each, and digest summary |

The test then opens a task, a Lead message and a stand-in queue item. Each must read its
details once, not before opening. Another boss on the same fixture, just started, must
answer the first view's GETs, one after another, within 1.5 s in all. That time is held
strictly only in a release build of those two tests alone, as CI's `latency` job runs them with
`PROOFKIN_STRICT_LOAD_BUDGET=1`; in the suite's run, a debug build among other tests, each
prints the time it measured and fails only above 10 s. The request and byte budgets hold in
every run.

### The Settings budget

([#3536](https://github.com/mcbelton/proofkin/issues/3536).) Settings follows the same rules as
the first view. It reads only the section on screen, and the others as they scroll into view:

- **At most 8 requests when `#settings` opens**, which reads only its first section, **This
  agent**. The plan settings come in one read
  ([`GET /api/plans/settings`](#plan-settings-in-one-read)), and `GET /api/repo-accounts`
  answers from its last state.
- **Each `#settings/<section>` reads only what that section draws**, such as `#settings/github`
  or `#settings/workers`, not the data of the sections beside it.
- **No endpoint is read twice** while Settings opens or moves from one section to another.
- **With a warm agent, Settings is quiet within 400 ms.**

After the first view settles, both load-budget tests open `#settings`, then
`#settings/github` and `#settings/workers` on that same agent. They print each section's
request count and the time from navigation to its last API response. The request limits and
the check for duplicate reads across the whole visit hold in every run. The 400 ms limit
applies to each section in CI's `latency` job with `PROOFKIN_STRICT_LOAD_BUDGET` set.
Otherwise the time fails only above 10 s.

## Host on a VPS (container image)

A boss can run on a server under your own domain, such as a Hostinger VPS with Ubuntu, from
the container image each release publishes: `ghcr.io/mcbelton/proofkin:<version>` (and
`latest`), for amd64 and arm64. [docs/vps.md](vps.md) walks through it: DNS, the
firewall (only 443 and the peer port open), the identity key, allowed hosts and the GitHub
sign-in, backups, upgrades and reaching peers.

- **[deploy/compose.yaml](../deploy/compose.yaml)** runs the agent with
  `--ui --ui-listen 0.0.0.0` behind [Caddy](https://caddyserver.com/), which gets the TLS
  certificate for your domain by itself and forwards the headers the web UI checks. The web
  UI's port is never published: it is on an internal network only Caddy shares. Only 443
  and the agent's UDP peer port are. The profile lives on a volume, `/data`.
- **The identity key** comes from a file: without a key store, the agent reads its key
  (64 hex digits, `openssl rand -hex 32`) from the file `PROOFKIN_IDENTITY_FILE` names,
  mounted read-only. It is never stored in the profile, built into the image or logged; a
  missing file is an error, never a new identity; on Linux and macOS a file its group or
  other users may read is refused (`chmod 600`). Digital workers keep identities of their
  own. Outside a container, the key store stays the default.
- **The image** is distroless: no shell, running as user 65532. Its health check is
  `proofkin ui health --port 7420`. `docker stop` stops the agent like Ctrl+C. Other
  secrets are owner-only files in the profile (`PROOFKIN_SECRET_STORE=file`).
- **Upgrade** by pulling the next tag; `proofkin --upgrade` in the image says so instead of
  replacing the binary, and stays for installs.
- **No coding tools in the image**: no Node, Copilot CLI, git or gh. The hosted boss plans,
  chats and delegates to its peers, which run the tasks on their own computers.

Building the image yourself: `docker build -t proofkin .`. Its page loads each script on its
own; a release's image serves them [bundled](develop.md#the-web-uis-bundle). To build it so,
bundle into a folder of the build context first and name it:
`node scripts/bundle-ui.mjs ui-bundle`, then
`docker build --build-arg PROOFKIN_UI_BUNDLE=ui-bundle -t proofkin .` (with
`ESBUILD_VERSION` set as the bundle script asks). CI builds it on every pull
request and runs [scripts/image-smoke.sh](../scripts/image-smoke.sh) on it.
