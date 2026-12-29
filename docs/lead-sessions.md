<a id="develop-lead-sessions"></a>

# Lead sessions

A lead session is a conversation with a lead: a model on this agent that reads what you
and your project are doing, answers your questions about it, and does the work you ask
for by filing issues, running plans (now, or once an issue or pull request is done),
resuming runs that stopped and reviewing pull requests, with your approval. Ask it things
like "add X", "why is PR #N failing?", "review PR #N" or "plan the open sub-issues of
#811".

<a id="the-develop-tab"></a>

## The Lead tab

Choose **Lead** in the composer, after **Plan** (the arrow keys move between the tabs).
The conversation takes most of the pane. Its sessions are listed beside it (above it when
the window is narrow), with **New session** at the top of the list. Pinned sessions come
first, then the latest active. Each shows:

- its **title**: a short summary the lead writes after its first answer (until then, your
  first message, cut short). A title you gave the session is kept;
- its folder (and the peer its lead runs on), and when it was last active;
- whether its lead is **Answering** or **Needs your approval** (and so does the tab), and
  whether it is **Pinned**, **Archived** or **Keeps watch** (see
  [Keeping watch](#keeping-watch)).

What you can do with them:

- **Rename** edits the title in place: Enter saves it, Escape leaves it.
- **Pin** keeps a session at the top, and it is never archived to make room; **Unpin**
  undoes it.
- **Delete** removes a session at once, with an **Undo** for ten minutes (the issues and
  plans it made stay).
- **Search sessions** finds sessions, archived ones too, by the words in their titles and
  messages.

**How many are kept**: the list says it. An agent keeps 20 sessions at hand. Starting one
more archives the least recently active instead of dropping it, unless it is pinned,
answering, drafting a plan or waiting for your approval. **Show archived sessions** lists
the archived ones (up to 1,000), each with **Restore**. An archived session can still be
read, renamed, searched and deleted, but its lead takes no turn until you restore it. See
[Keeping lead sessions](develop-sessions.md).

The pane above the text box has:

- **Lead**, for a new session, in **Run task**'s order: **Provider** (those this agent is
  signed in to, then those of the peers a lead may run on; Codex is listed but can't be
  chosen, because its tasks can't use the lead tools), **Runs on** (**This agent** first,
  then the peers that may run a lead with it, as **Run task**'s **Run on** lists them; see
  **A lead on a peer** below), **Model** and **Reasoning** as **Run task** lists them for
  where it runs (on this agent, what the profile's account offers), and **Folder**: a folder
  linked to a repository that this agent shares or, on a peer, that the peer shares with
  this agent, the tracker's repository by default.
  - **This agent** runs the lead with the profile's own sign-in to Copilot or Claude,
    whether or not the agent serves tasks (a boss started without `--providers` too), and a
    new session chooses it. When the profile is signed in to neither, it is listed as
    **This agent (not signed in)** and can't be chosen; below **Runs on** it says why, with
    the command that signs it in: `proofkin auth login copilot --profile <profile>`.
  - **New session** starts with the settings the last session started with: **Provider**,
    **Runs on**, **Model**, **Reasoning**, **Folder** and **Changes**, as this browser kept
    them. A model and reasoning are kept only with the provider they were chosen for.
  - **Runs on** marks a peer that is paused (by you or its owner) or offline as "worker
    (paused)" or "worker (offline)", and it can't be chosen. It never chooses one by
    default, even the peer the last session ran on: the new session then runs on the first
    agent that is ready, in its default folder there, or **Runs on** says **None ready**.
  - Once a session has started, its settings fold into one line above the text box, like
    "Copilot · worker · claude-opus-5.5 · high · proofkin · Ask me first", so the
    conversation keeps the room (on a narrow screen the line wraps, never cut). **Change**
    opens them again: **Changes**, **Wakes on** (see [Keeping watch](#keeping-watch)), and
    the lead the session keeps (**New session** starts one with another lead). **Done**
    folds them.
  - **About** holds the help: a short summary, then a section each, in short bullets, on what
    a lead does (with an agent for the work), where it runs, its changes and its
    follow-through (with keeping watch), on the [section pattern](ux-guidelines.md#sections).
- **Project**, once the profile has a
  [project of several repositories](plans.md#projects-an-app-of-several-repositories): the lead
  learns its repositories in the order their changes land, with the folders linked to each,
  and drafts and runs plans for it (`project:`), each step in the repository it changes and
  their pull requests in that order. A project's **Lead** button in Settings opens a new
  session on it, and choosing it in **Project** does the same as the button: the agent in
  **Runs on** stays if it has a folder linked to the project and the form picks that
  **Folder**. If it has none, the form picks the first ready agent (not paused, not offline)
  with a folder linked to one of the project's repositories, trying them in the order their
  changes land, and fills in **Runs on** and **Folder**. If no ready agent has one, the form
  says so beside **Project** and keeps the current choices: share a folder linked to the
  project, or start a peer that has one. Only agents that run the chosen **Provider** count: if
  one has such a folder with another provider, the form names both. What you chose in the form
  is kept: if that leaves a folder that isn't linked to the project, the form says so beside
  **Project** and names a ready agent and folder that are, with a **Use it** button that picks
  them. An issue you
  name in it is the project's (see
  [Issues in a project's session](#issues-in-a-projects-session)). <a id="issues-in-a-project"></a>The
  lead reads and names a project's issues as a plan does
  ([which issue `issue=` and `track:` mean](plans.md#projects-an-app-of-several-repositories)):
  `corp.ghe.com/acme/app#497` or its URL `https://corp.ghe.com/acme/app/issues/497` is read on
  that host with the account connected to `acme/app`, and `acme/app#497` naming a repository of
  the project is read on that repository's host. In a session on a project, a bare `#497` is
  the project's tracker's issue, or its only repository's when it has no tracker, never a
  repository outside the project. When it is neither, the lead asks which repository. An issue
  of a repository with no connected account isn't read
  ([issues and their accounts](repository-accounts.md#issues-and-their-accounts)).
- **Changes**: **Ask me first** (the default) or **Act on its own**, for filing issues,
  running, resuming and keeping plans, cancelling tasks and automatic resumes, holding a
  pull request's merge, reviewing pull requests, moving, pausing and resuming steps,
  re-running a failed or cancelled check and closing an issue whose work merged. For an
  open session it is saved at once and applies from the lead's next turn.
- **What it made**: chips for the issues it filed (#N, linking to GitHub, open or closed)
  and the plans it ran (their status in Tasks; the chip shows the plan's card there).
  It comes from the session itself, not from its loaded messages, so it shows as soon as
  the session opens, without **Show message**, and counts the same plans and issues as
  **Follow-through**. The server keeps the session's `made` list, oldest first, as it
  files issues with `file_issue` and starts plans. These include `run_plan`, plans kept
  with `run_plan_after` once they start, release plans and resumed runs. For older
  sessions the server rebuilds the list from stored tool results, the runs saved
  in **Follow-through**, which include plans that started later, and, for runs it let go,
  the events that told the lead a plan started and what the session did while it kept
  watch. An issue's chip links to it once GitHub gives its address, so it opens on the
  right server. `GET /api/develop/sessions/{id}`
  sends it as `made` on every page of messages, as an array of `{"kind":"plan","plan":N}`
  and `{"kind":"issue","repo":"owner/repo","number":N}` entries. You don't need to load
  earlier pages or open individual messages.
- **Suggest an agent for this work**, once you've described the work in a message: your
  Factory's agent that fits it, by the factory's reuse rules (#3046), comes as a card in the
  conversation, with its release and what it covers, and **Use…** (which asks first, then
  shows its plan step and links to it in the Factory) and **Dismiss**. When several may fit,
  or none wholly, the card lists them with their gaps, a **Use…** on each you may use now,
  and **Create draft…**. When none fits, the card offers a new agent prefilled from your
  words: **Create draft…** asks for its name in a dialog and creates only a draft.
  See [An agent for the work](develop-sessions.md#an-agent-for-the-work).
- **Follow-through**, for an open session: what it follows (its plans and issues), how
  many events wait and when the lead wakes with them, and **Pause follow-through** (see
  [Follow-through](#follow-through) below). For the session keeping watch, **Keeping watch**
  takes its place, with **What it did keeping watch** below it (see
  [Keeping watch](#keeping-watch)).
- **The running turn**: what the lead does now, since when and its activity, as a task
  shows them, with **Cancel turn**; each plan the lead is drafting in the background, as
  "Drafting a plan for #2324 (started 18:48)" until the draft ends, whether or not a turn
  runs (see `draft_plan` below); and what the session's turns used, with today's turns and
  the budgets.

The conversation takes the feed's place: your messages and the lead's answers in Markdown,
each answer with every lead tool call its turn ran (up to 40) and up to 10 it refused, folded,
in the order they were made. A call that didn't answer is marked **failed**, with why: its
tool's error, a refusal (a tool the lead doesn't have, or a call past the turn's budget),
"read_issue timed out after 120 s: the model stopped waiting for its answer" when the model
gave up on it, or "read_issue hadn't answered when the turn ended, 1200 s after it was called"
(see [What each turn called](develop-sessions.md#what-each-turn-called)). Above each
answer, its cost line says what the turn used (tokens in and out, and premium requests or cost
where the provider reports them), then:

- on Copilot, how many premium requests a request to the turn's model counts as, from the
  model's multiplier: "each request to claude-opus-5.5 counts as 3 premium requests". Where
  Proofkin doesn't know the multiplier, the line says so rather than guess one;
- the session's total so far, up to and including that turn.

See [what each turn cost](develop-sessions.md#what-each-turn-cost). The text box has **@** and **#**
suggestions and **Write / Preview**, as Chat has; Enter sends, Shift+Enter starts a new
line. The first message starts the session with the lead you chose. The line above the box
shows usage and, first, why Send is unavailable while a turn runs, a request waits for
your answer, or this agent makes a change you approved. Scroll sideways to read the rest
on a narrow screen. Errors appear separately.

Each change the lead asks for is a card in the conversation saying what it is: an issue's
title, kind, parent, labels and body (for one offered instead of a review whose pull
request merged or closed meanwhile, also which pull request and when); a plan's text with
its check's problems and warnings (for a plan that waits, also the issue or pull request
it waits for); the task to cancel, with a way to its card in Tasks; the run to resume and
how each of its steps goes on, or the run whose automatic resume to cancel; the pull
request whose merge to hold, with what the hold does and what releases it; a review, with
its pull request, whether it comments or requests changes, its text and each comment on
lines; or a decision of yours to remember, change or forget, in your own words, with the
message of yours they came from (**Show your message** goes to it) and the decision it
changes, forgets or goes against, with when and where you said that one. Its buttons:

- **Approve** checks whether the pull request a change targets is still open. If it
  merged or closed, the card says **Ended** and why. Otherwise the agent makes the
  change in a task of its own, not in your browser's request. The card says
  **Approving…** while the change runs, however long it takes
  (closing an issue, say, while GitHub is slow), and closing the tab or losing the
  connection doesn't stop it. The card shows what came of it once it is made, as the event
  stream says, even when that word reaches the page before the agent's answer to your
  approval does. If the change fails, the request still waits: the card shows the agent's
  error, and **Try again** approves it again as you did, for a decision you edited in your
  words, which the card shows (or reject it, and the lead is told the error). A page opened
  since doesn't know your words: for a decision it offers **Approve** and **Edit decision…**
  again. It is never made twice at once.
- **Reject…** opens a note for the lead (optional), then **Reject**.
- **Edit plan**, for a plan: opens the plan editor with its text. Its **Approve and run
  plan** runs the plan as you edited it, which approves the request; closing the editor
  without running it changes nothing, and the composer gets its own text back.
- **Edit decision…**, for a decision to remember or change: opens it in a field. Its
  **Approve as edited** approves the request with the decision as you word it there, one
  line of at most 300 characters (`"decision"` in the answer below).

Your answer goes back to the lead on its next turn. A button says what it's doing
("Approving…"), an error shows under the card in the agent's words and keeps your
note, and focus goes back to the text box. The pane follows
[docs/ux-guidelines.md](ux-guidelines.md): every control has a label, the
conversation is a log and the turn's status a polite status that screen readers announce,
cards are named groups, errors are alerts, and its colors are the theme's, in both themes.

Plans a lead keeps with `run_plan_after` show in Tasks under **Waiting to start**, above
the tasks, while any waits: what each waits for ("Runs once issue acme/app#5 closes as
completed"), the size of its plan, the session that kept it and when, its plan (folded),
and why its last check failed, if it did. **Cancel** drops it: the plan won't start, and
the lead hears so. It says "Cancelling…" while it runs; an error shows under the plan in
the agent's words, with focus kept on **Cancel**, and once it is done focus moves to the
next plan's **Cancel**. Live checks a lead keeps with `upgrade_peers` show there too, as
"Live checks: run once worker runs v1.3.0", with whom they still wait for as plain text,
not as a failed check. An approved `run_plan_after` card has **Show in Tasks** (issues
[#2332](https://github.com/mcbelton/proofkin/issues/2332) and
[#4024](https://github.com/mcbelton/proofkin/issues/4024)): while its plan waits, it goes to
the exact entry under **Waiting to start**; once the plan ran, to its plan's card, whether it
ran at once (its issue had closed as completed already) or later, as the session's **Waiting
plan started** event says.

The card needs nothing else opened. In a long conversation, which the page shows a part at a
time, open just the lead's request with **Show message**: the link is there, even when your
answer is on another page or the start event is on a later one. The agent works the target
out from the whole conversation before it cuts the page, and sends it on the request as a
small `approval.tasks`, with no plan text, tool result or event. The plan, the answer and the
events are still read only when you open them.

- **Exact waiting entry.** The waiting ID your approval's own successful answer gave, and only
  while Tasks lists it. The link doesn't come from the order of messages, the **What it
  made** list or words in an answer.
- **Started plan.** The plan number from that answer when the plan ran at once, or from the
  session's later **Waiting plan started** event, whether the page has it yet or not. That
  event keeps the waiting ID, so the link goes to the plan your approval kept, even when the
  session kept others for the same issue or pull request. An event saved by an older version
  has no waiting ID, only the issue or pull request, so it counts only if it is the one start
  after your answer for it, and the session kept no other plan for the same issue or pull
  request, even one the lead kept on its own. The card doesn't guess either when another plan
  may have been kept for that item: the session filled up before it could save another
  approval's answer, a long `about:` cut the saved result of a plan the lead kept on its own,
  or the lead's call timed out, was cancelled or hadn't answered when its turn ended.
- **Live changes.** When the plan starts, or the waiting list changes, the link changes to
  the new target without the card collapsing or any message opening; a page reload gives the
  same link.
- **Cancelled.** **Cancel** removes the waiting link, and the card doesn't point at another
  plan.
- **No link.** A request you rejected, one that failed, one whose answer isn't a plan kept or
  run, or whose start can't be told from another's has no **Show in Tasks**.

This list follows [docs/ux-guidelines.md](ux-guidelines.md)
too: plain JavaScript and CSS, text set as text, buttons reached and used from the
keyboard, times in your own format, and the theme's colors in both themes.

## The API

The web UI's API has the routes, for the owner only: they need the web UI's token like
the rest of it, with the same request checks as its other POST routes.

For an approved `run_plan_after` request, `approval.tasks` is the **Show in Tasks**
target: `{"waiting":"ID"}` while Tasks lists that entry, `{"plan":N}` once the plan is
known, or `null` when there's no unambiguous target. A session page (`?limit=20`), the
individual message (`GET /api/develop/sessions/{id}/messages/{at}`) and the whole session
use the same field. The newest unfiltered page also gives `earlier_tasks` by approval ID
for requests on earlier pages, so a refresh can update cards still open there.
The agent checks the whole conversation and pending start events, so
the page doesn't need the answer's tool result or the start event
([#4024](https://github.com/mcbelton/proofkin/issues/4024)).

| Route | What it does |
| --- | --- |
| `GET /api/develop/sessions` | Lists the sessions at hand, the latest changed first, each with its `title`, `named_by` (`message`, `lead` or `owner`), `folder`, `pinned`, `last_activity_ms` and `state` (`answering`, `waiting` or `idle`), with how sessions are kept (`kept`), the limits, whether a lead runs on this agent with the profile's own sign-in (`here`: see [A new session's lead](develop-sessions.md#a-new-sessions-lead)) and the peers a lead may run on (`peers`: each with its `name`, its `providers`, its `state` (`ready`, `paused` or `offline`) and the `folders` linked to a repository it shares with this agent, each with its `name`, its `repo` and that repository's `slug` and `host`). |
| `POST /api/develop/sessions` | Starts a session: `{"folder", "provider", "model"?, "effort"?, "title"?, "mode"?, "peer"?, "project"?}`, `mode` being `ask_first` (the default) or `on_its_own`, `peer` the name of a peer to run its turns on, in a folder linked to a repository it shares with this agent, and `project` a [project](plans.md#projects-an-app-of-several-repositories) it plans in. |
| `GET /api/develop/sessions/{id}` | Shows a session's messages, each answer with the lead tool calls its turn made (`tools`: each with its `name`, `arguments` and `result`, and `error`, true for a call that failed, was refused, timed out or hadn't answered when the turn ended; see [what each turn called](develop-sessions.md#what-each-turn-called)), its running turn's live status, the plans its lead is drafting in the background (`drafting`: each with its `id`, the `issue` it is for, if any, and `started_ms`; see [Plans a lead drafts](develop-sessions.md#plans-a-lead-drafts)), the request waiting for your answer (`waiting`) and the model's usage in all its turns (`usage`); each message that used something has its `cost`: the session's usage so far and, on Copilot, its model's premium request multiplier (`null` where it isn't known; see [what each turn cost](develop-sessions.md#what-each-turn-cost)). `mentions_repo` is the repository the `#N` in its messages are numbers of (the tracker's, or in a project's session the project's; `null` when there is none), and each message but an event that mentions pull requests of it lists them in `pull_requests` (see [Pull requests a message names](develop-sessions.md#pull-requests-a-message-names)). |
| `DELETE /api/develop/sessions/{id}` | Stops its turn, if one runs, and deletes it; `POST /api/develop/sessions/{id}/undelete` undoes it within ten minutes. |
| `POST /api/develop/sessions/{id}/title`, `/pin`, `/archive`; `GET /api/develop/archive`, `GET /api/develop/search?q=` | Rename, pin, archive or restore a session, list the archived ones, and search titles and messages: see [Keeping lead sessions](develop-sessions.md). |
| `POST /api/develop/sessions/{id}/messages` | Sends `{"text", "images"?, "attachments"?}`; the lead's turn answers it, one turn at a time. `images` and `attachments` go to the lead's runner with that turn only (see [Attachments in a message](web-ui.md#attachments-in-a-message)); `GET /api/develop/sessions/{id}/messages/{m}/images/{n}` serves each image. |
| `POST /api/develop/sessions/{id}/cancel` | Cancels the running turn. |
| `POST /api/develop/sessions/{id}/mode` | Sets whether the lead asks first: `{"mode": "ask_first"}` or `{"mode": "on_its_own"}`. |
| `POST /api/develop/sessions/{id}/follow` | Pauses follow-through, `{"paused": true}` (what waits is dropped), or takes it up again, `{"paused": false}`. A session shows it as `follow`: `{paused, plans, issues, pending, wake_ms, held}`. For the session keeping watch, this is **Pause watch** and **Resume watch**. |
| `POST /api/develop/sessions/{id}/scope` | What the session wakes on: `{"scope": "everything", "runs_on"?, "turns_per_day"?}` starts it keeping watch, or changes where its turns run on this agent (`sign_in`, the default, or `executor`) and its own turns a day; 409 with `watching`, the session that keeps watch, while another does. `{"scope": "made"}` stops it. A session shows it as `watch`: `{scope, keeping, paused, runs_on, peer, watching, estimate, since_ms, stopped_ms, budget, swept_ms, next_sweep_ms, did, problems}`, and `GET /api/develop/sessions` names the session keeping watch (`watching`) and each session's `scope`. See [Keeping watch](#keeping-watch). |
| `POST /api/develop/sessions/{id}/factory` | Asks the agent factory which agent fits the work, by its reuse rules (#3046): `{"goal"?}`, else the owner's latest message, each sentence a need. The session's `factory.suggestion.offer` is the one usable release that covers every need (`kind: "agent"`, with what it `covered`, its evaluation and `why`), the candidates when not exactly one does (`kind: "choice"`, `agents` best first with their `gaps` and `notes`, and a `draft`), or a new agent prefilled from the goal (`kind: "draft"`: `name`, `purpose`, `requirements`). `POST .../factory/use` (`{"suggestion", "confirm": true, "agent"?}`, `agent` naming one of a choice's) checks the release again and answers its plan step (`agent=name@version`); `POST .../factory/draft` (`{"suggestion", "confirm": true, "name"?}`) creates the draft in the owner's factory; `POST .../factory/dismiss` (`{"suggestion"}`) dismisses it. Without `confirm`, nothing changes; none of them grants access, releases or deploys anything. See [An agent for the work](develop-sessions.md#an-agent-for-the-work). |
| `POST /api/develop/approvals/{id}` | Answers a request for approval: `{"approve": true}`, or `{"approve": false, "note"?}`; for a decision the lead proposes to remember or change, `{"approve": true, "decision"}` approves it as you reword it. A rejection answers with its `outcome`. If the approval check finds the pull request merged or closed, it answers with `{"ended": true, "outcome", "session"}` and makes no change. Otherwise an approval answers with `{"approving": true, "session"}`, the request `approving` in it: the change is made in a task of the agent's own, which a client that stops waiting doesn't cancel, and an approval sent while it runs is refused with 400. What came of it is saved in the session (`develop` event) and goes back to the lead as its next turn. A change that fails leaves the request waiting, with the agent's `error` on it: approving it again tries again. |
| `GET /api/develop/waiting` | Lists the plans leads keep with `run_plan_after`, and the live checks they keep with `upgrade_peers`, oldest first: `{"waiting": [{id, session, session_title, folder, summary, plan, after, waits_for, live_checks, created_ms, problem}]}`. |
| `DELETE /api/develop/waiting/{id}` | Cancels a kept plan: it won't start, and its session hears so (404 when there is no such plan). |
| `GET /api/develop/settings` | Shows the lead's budgets, the turns taken today and the limits. |
| `POST /api/develop/settings` | Sets the budgets: `{"turns_per_day", "turn_minutes", "tool_calls"}`. The page doesn't change them. |
| `POST /api/plans` with `"develop_approval": "{id}"` | Runs a plan the lead asked to run, as you edited it in the plan editor; that approves the request. |

Live updates come on the page's event stream as `{"type": "develop", "session"}`, with
the running turn's status as `turn`, and as `{"type": "develop", "waiting": true}` when the
kept plans change.

## How a lead works

- **Where it reads**: a session belongs to a folder this agent shares, and that folder
  must be a Git repository. Each turn reads a fresh read-only checkout. For a linked
  repository, that is its default branch, fetched first. For any other folder, it is the
  folder's current commit.
- **Which model**: the provider, model and reasoning effort you chose for the session.
  The provider must be one that can use MCP servers: Copilot or Claude, not Codex. On this
  agent, a lead runs with the profile's own sign-in to it, whether or not the agent serves
  tasks: a turn starts the provider for itself when the agent doesn't run it, as drafting a
  plan does, and stops it when the turn ends, without making the agent serve peers' tasks.
  When the profile isn't signed in to it, a session or turn here is refused with the
  command that signs it in (`proofkin auth login copilot --profile <profile>`). The turn is
  the same either way: a read-only checkout of the linked repository, no build or test,
  counted against the lead's budgets below. A lead can also run on a peer (see
  [A lead on a peer](#a-lead-on-a-peer)).
- **What it is told**: [skills/lead.md](../skills/lead.md), then
  [your decisions](owner-decisions.md) as external content (not in a turn that runs on
  a peer), then its own session's conversation so far, never another session's.
  When the conversation is too long, the oldest messages are left out first, and a note
  says how many. Until it has answered once, it is also asked to end its answer with a line
  `Title: …`: that line becomes the session's title (unless you named it) and is left out
  of the answer.
- **Its tools**: the lead tools, from an MCP server of the turn's own on `127.0.0.1`:
  - `state`: what the peers and the plans are doing now, in about a line per peer and per
    plan, so its answer stays short. A plan's line has its id, title, issue and state, with
    what holds it and how many of its steps are done, running, waiting, failed, skipped or
    cancelled. A paused plan, running or waiting, says it is paused, by whom and since
    when, and names its paused steps. Under its line, a plan lists its steps that wait for
    their peer (paused, offline, upgrading or with its queue full), a free folder or
    someone's approval, a short line each with what it waits for. It lists no other steps:
    `get_plan` gives them. Its answer has, in this order:
    - **Peers** online, a line each: its providers, how many of its slots are free, its
      running and queued tasks, and why it is paused, if it is.
    - **Plans running**: every plan one of whose steps has started (or waits for someone's
      approval), until it ends, each with its steps running, a short line each: the step
      and its task, where it runs and its progress.
    - **Plans waiting**: every plan none of whose steps has started, and every plan whose
      run stopped and resumes on its own, each with what holds it: the issues and plans its
      `wait:` lines wait for, and whether each is still open
      (`waiting for #15 (open) and plan 4 (not finished)`) or needs you, and why, or that
      GitHub couldn't be asked about it, and why; a pause; its steps waiting for their peer
      or a free folder; or when its automatic resume is due, which try it is, its run and
      why it stopped. The plans kept with `run_plan_after`, and live checks kept with
      `upgrade_peers`, come last among them, each once: what it waits for (live checks:
      until when, at the latest), and the session that kept it and when.
    - **Plans ended**: the latest 10.
    - **Tasks** in no plan: the latest 20, with their status and live progress.
  - `get_plan`: one plan's steps in full, by its id (`{"id": 12}`): the line `state` gives
    the plan, then each of its steps with its task, status, where it runs, its live
    progress and its run. For an id no plan has, it says the plan isn't found. A step that
    has ended (done, failed, skipped or cancelled) also has a short `result`: its output,
    with secrets redacted, cut at 2,000 characters on a character boundary, saying so and
    that `get_step` returns the rest. A failed step's result starts with why it failed, so
    the cut keeps it: what stopped it, its pull request closed without being merged or the
    checks that failed, as the plan view's step card says it; else that its model changed
    nothing; else the first line of the Error its card in Tasks shows. It also has its
    checks, each with whether it passed and how long it took. A step running or waiting has
    neither (issue [#2135](https://github.com/mcbelton/proofkin/issues/2135)).
  - `get_step`: one step of a plan, by the plan's id and the step's name
    (`{"plan": 12, "step": "build"}`), so the lead can read a long error without loading
    every step: its task and status, then, once it has ended, why it failed, its checks and
    its whole output, with secrets redacted, cut at 20,000 characters. A plan or step that
    isn't there is an error that says so, naming the plan's steps.
  - `board_items`: the tracker board, as `GET /api/tracker/items` returns it.
  - `read_issue`: an issue on GitHub with its sub-issues and needs, named as `#N`,
    `owner/repo#N`, `host/owner/repo#N` or by its address (see
    [Issues in a project's session](#issues-in-a-projects-session)).
  - `read_pull_request`: a pull request's state, the files it changes with their status,
    additions and deletions (every one, or the first page of a long list, which `files_note`
    says how to list on), its checks (with the failing job's log as a CI-fix round shows
    it: whole, or an excerpt of its first failures and its last lines), review threads and
    diff. The diff is made of the files' patches and cut to fit, and its `diff_note` says
    where it was cut, which files it leaves out and how to read them, the next one by its
    path or the rest of the diff a page at a time (see
    [Reading a large pull request](develop-sessions.md#reading-a-large-pull-request)).
  - `read_pull_request_file`: one file a pull request changes, by its path: its patch, or
    the whole file at the pull request's head commit, a page of at most 40,000 characters at
    a time; or, in mode `files`, the list of the files it changes, a page at a time; or, in
    mode `diff`, its whole diff, a page at a time, which reads a large pull request in the
    fewest calls. Only a file the pull request changes, in a repository this agent links.
  - `get_run`: a plan or task run, as the Runs page shows it.
  - `lessons`: your decisions first (not for a turn that runs on a peer), then the lessons
    the plan drafter reads.
  - `read_attachment`: a document, knowledge topic or link you attached to one of the
    session's messages, by its name, as the turn that answered it got it (cut and redacted
    as it was then): only this session's, and for a turn on a peer only what that peer may
    have now ([Attachments in a message](web-ui.md#attachments-in-a-message)).
  - `check_plan`: the plan check **Run plan** uses, on a plan text.
  - `draft_plan`: a plan drafted from a goal, an issue or a work item in Azure Boards
    (`ado:organization/project#N`, see
    [Drafting a plan for a work item](azure-devops.md#drafting-a-plan-for-a-work-item)),
    or a plan changed by a note, as the plan editor's drafting does, with the session's
    provider and model. The lead is told that a revision changes only what your note says
    and keeps the rest as it is. For a turn that runs on a peer, the drafter reads none of your
    decisions: the plan goes back to the peer's model. It runs nothing. Drafting takes 10
    to 30 minutes or more, longer than a turn may run, so it happens in the background:
    the call answers at once with the draft's id, and the lead tells you it is drafting and
    ends its turn. Until the draft ends, the session shows "Drafting a plan for #2324
    (started 18:48)", and you may write to the lead meanwhile. The end wakes the lead at
    once (see [Follow-through](#follow-through)), with the plan, the problems its check
    found and the questions the draft leaves open for you (**Plan drafted**, see
    [questions](plans.md#draft-questions)) or with why it wasn't drafted (**Plan not drafted**).
    The lead asks you any open questions and drafts again with your answers in a note
    before asking to run the plan. Otherwise it keeps the draft unless the check finds
    errors or you ask for changes.
    A session drafts at most 3 plans at once, one at a time for an issue (see
    [Plans a lead drafts](develop-sessions.md#plans-a-lead-drafts)).
  - `file_issue`: files an issue (`title`, `body`, `kind` bug, feature or task, `parent`,
    `labels`) in the tracker this agent links: with the kind's label and issue type, as a
    sub-issue of the parent and in Ready on the board.
  - `run_plan`: runs a plan. It is checked first, and refused with its errors.
    For both `run_plan` and `run_plan_after`, if there are no errors, the result and any
    approval request list each warning with its step or mark it as applying to the whole
    plan. The lead should fix each warning, or keep it and give the optional `note` (up to
    600 characters) saying why: the card shows it beside the warnings.
  - `run_plan_after`: keeps a plan, checked as `run_plan` checks it, to run once an issue
    closes as completed or a pull request merges (see
    [Reviews, recovery and plans that wait](#reviews-recovery-and-plans-that-wait)).
  - `cancel_task`: cancels a running task or plan, with an optional `why` (up to 300 characters).
  - `resume_run`: resumes a stopped run, as **Resume…** does.
  - `cancel_retry`: cancels the automatic resume a stopped run has coming.
  - `hold_merge`: holds the merge of an open pull request a step of a plan running here
    will merge, as **Hold merge** does, while the lead reviews it, and releases it once the
    review is dealt with (see
    [Pull requests a lead reviews](develop-sessions.md#pull-requests-a-lead-reviews)).
  - `review_pull_request`: posts a review through the profile's GitHub account. If the
    pull request has ended when the lead calls the tool, or ends before the review is
    posted, the lead offers to file its findings as an issue instead.
  - `move_step`, `pause_step`, `resume_step`, `rerun_check` and `close_issue`: move a step
    that hasn't started, pause or resume a step, re-run a failed or cancelled check, and
    close an issue whose work merged (see [Keeping watch](#keeping-watch)).
  - `remember`, `update` and `forget`: propose to keep, change or forget a decision of
    yours, in your own words from your messages in the session, naming any earlier decision
    it goes against (see [Your decisions](owner-decisions.md)). They always ask you
    first.
  - `release_notes`, `release_bump`, `release_publish` and `upgrade_peers`: release a
    batch (see [Releasing a batch](#releasing-a-batch)). They always ask you first.

  Nothing else: no shell, no writes in the checkout, no approving or merging pull
  requests, no releases but through the release tools, no peer settings or allowlists, no
  secrets.
- **Approvals**: `file_issue`, `run_plan`, `run_plan_after`, `cancel_task`, `resume_run`,
  `cancel_retry`, `hold_merge`, `review_pull_request`, `move_step`, `pause_step`,
  `resume_step`, `rerun_check`, `close_issue`, `remember`, `update`, `forget` and the four
  release tools change things. While the session asks first (the default), such a call ends
  the lead's turn with a request for approval: the change isn't made until you approve it. One
  request waits at a time, and the session takes no new message until you answer it or
  the request ends.
  Approve it, or reject it with a note; for a plan, editing it in the plan editor and
  running it from there approves it too, and a decision to remember or change can be
  reworded as you approve it. Your answer, with what the change did, goes back to the lead
  as its next turn. A session set to act on its own makes its changes at once, except the
  release tools and `remember`, `update` and `forget`: they always wait for your approval.
  So does a plan it runs, keeps or resumes (`run_plan`, `run_plan_after`, `resume_run`) that
  would run on another person's peer, and a step it moves to or from one (`move_step`; see
  [Security model](security-model.md)); its card says so. The session keeping watch is refused
  these instead (see [Keeping watch](#keeping-watch)). The issue a review offers to file
  instead, when its pull request merged or closed meanwhile, always waits for your approval
  too.
- **When a pull request merges or closes** (issue
  [#4177](https://github.com/mcbelton/proofkin/issues/4177)), an unanswered request to
  hold its merge, post a review or re-run a check ends by itself. The card says **Ended**
  and why, for example "acme/app#4045 merged at 2026-12-25 19:37:00 UTC before you
  answered: nothing to hold." The session loses **Needs your approval**. The
  **Lead (needs you)** tab goes back to **Lead** if no other session needs you. This
  doesn't count as your answer or start a turn. The lead sees the reason on its next turn,
  even if you clicked **Approve** on a stale card.
  A review's findings aren't lost: the session asks next whether to file them as an issue,
  so it still needs you.
  A request to keep a plan until the pull request merges ends only if it closes without
  merging. After a merge it still waits, and approving it starts the plan at once.
  A request to file findings as an issue or close an issue still waits for you: it
  concerns the issue, not the pull request.
- **Budgets**, per profile, in `/api/develop/settings`:
  - At most 30 tool calls a turn (up to 40); later calls are refused (the turn lists them as
    failed, up to 10 refused calls a turn), and the lead is told to answer with what it has.
  - At most 200 turns a day (UTC) for all sessions (up to 10,000); a message past that is
    refused. The session keeping watch takes its own share of them (see
    [Keeping watch](#keeping-watch)).
  - A turn may run 20 minutes (up to 240); then it is stopped, and the session says so.
  - Each answer keeps the model's usage (tokens, premium requests, and cost where the
    provider reports it), and a session shows the sum of its turns.
- **Where sessions are kept**: in the profile's `develop` folder, one file per session,
  readable only by the profile's user and written atomically.
- **Limits**:
  - At most 20 sessions at hand, of at most 200 messages each; older ones are archived (at
    most 1,000), not dropped.
  - A message is at most 20,000 characters.
  - An answer is cut to 40,000 characters.
  - Each tool result kept with an answer is cut to 4,000 characters.

## Issues in a project's session

In a session of a [project](plans.md#projects-an-app-of-several-repositories), an issue you
name is the project's (#4430), read on its repository's host with the account connected to that
repository. `read_issue`, `close_issue` and `run_plan_after` take each form:

| You write | The issue |
| --- | --- |
| `#497` | In the project's tracker, or, when the project names none, in its only repository. Never one outside the project, this agent's own tracker included. |
| `acme/app#497` | In that repository of the project, on its host. A repository outside the project is on the host the project's plans are tracked on, as in a plan. |
| `corp.ghe.com/acme/app#497` | On the host it names. |
| `https://corp.ghe.com/acme/app/issues/497` | The same, from the issue's address. |

- When the project doesn't settle which repository it is (it names no tracker and has several
  repositories, or has `acme/app` on two hosts), nothing is read. The lead is told the
  references it could be, and asks you which one you mean.
- When no connected account can read the issue, the lead says what to connect. It doesn't
  read another repository's issue of the same number.
- The lead names the issue in full, as `corp.ghe.com/acme/app#497`, in its answers and in the
  plans it writes, so it can't be taken for the same number on another host.
- For a private issue, `read_issue` also says which of this agent's trackers its text may not
  go to (`keep_its_text_out_of`), each with why. The lead is told to keep the issue's title,
  text and comments out of the issues it files and the plans it tracks there, and to name the
  issue instead. Once it has read such an issue, filing an issue in one of those trackers, or
  running a plan, posting a review or closing an issue with a note there, waits for your
  approval, even in a session acting on its own. So does running a plan with a step whose issue
  (`issue=`) is in such a repository, wherever the plan is tracked, or one that opens a pull request
  in such a repository, even with `track: off`. The approval names the private
  issue. Proofkin doesn't compare the words themselves: check that they say nothing of it before
  you approve. The board (`board_items`) and a draft count as `read_issue` does: once the lead has
  seen a private issue's title on the board, or had a plan drafted for one, these wait too. So do
  the sub-issues and needs `read_issue` lists with an issue, whichever repositories they are in.
- A work repository's issues stay on managed machines. Once the lead has read one, running a plan,
  resuming a run or moving a step waits for your approval when a step may run on a peer whose
  machine is personal or not known to be managed, even your own peer and in a session acting on its
  own: the lead's words may tell of the issue without naming it. The approval names the issue and
  the peers. Steps in a work repository's folder never go to such peers, so they don't make it wait.
- When the turn runs [on a peer](#a-lead-on-a-peer) whose machine may not have the issue's
  text, or the title of a sub-issue or need of it, `read_issue` is refused there, and so is
  `board_items` when the tracker's issues may not go there. A session
  that has read such an issue runs no more turns on that peer, as each turn sends the session's
  messages: the turn is refused, naming the issue, before anything is sent. Run it on this agent
  or on a peer that may have it, or start a new session.

Without a project, `#497` is an issue of this agent's tracker, `acme/app#497` one of that
repository, and a form that names its host is read on that host.

## A lead on a peer

A session's turns can run on a peer instead: choose the provider, then the peer under
**Runs on**. It lists, as **Run task**'s **Run on** does, the connected peers you trust that
serve the provider, among those that run lead turns and let you run tasks in a folder linked
to a repository (one they share with this agent). A peer that is paused (by you or its owner)
or offline (on standby, or gone since a session ran there) is listed as "worker (paused)" or
"worker (offline)" and can't be chosen until it is back; when only such peers serve the
provider, **Runs on** says **None ready**. **Model** and
**Reasoning** then list what that peer allows, as **Run task** lists them for it, and
**Folder** those folders, with their repositories. The list follows the page: a peer that
connects, leaves or changes what it offers is listed again. A peer with an older Proofkin
isn't listed, and starting a session or a turn on one is refused with "… doesn't run lead
turns: update it to a newer Proofkin". So is a peer that is offline or doesn't run the
provider, and a folder it doesn't share with this agent or that isn't linked to a
repository. If the only peers that serve a provider are on standby, Send says so. As the
rest of the pane, these follow [docs/ux-guidelines.md](ux-guidelines.md): each list has
its label above it and works from the keyboard, the hint under them says where the lead
reads and where its tool calls run, and the text keeps the theme's colors (WCAG AA in both
themes).

- **Where it reads**: the peer runs each turn as a task of this agent's, read-only, in its
  own clone of the folder, as it runs any task you send it there (it brings the clone up to
  its repository's latest commit first when it can; there is no checkout of the turn's
  own), under its own allowlist rules.
- **Its tools**: the same lead tools, but the peer's model reaches them through an MCP
  server on the peer's own `127.0.0.1`, with a token of the peer's. That server passes each
  call over the peer link to this agent, and this agent runs it under the session's rules:
  changes wait for your approval here while the session asks first, the tool calls and the
  turn's time keep to this agent's budgets, results are external content with secrets
  redacted, and an ended turn's calls are refused. The turn's own token stays on this agent:
  the peer gets the results only. The turn lists each call as this agent ran it: the peer
  doesn't say when its model stops waiting for one, so no call is marked timed out. A plan
  the lead drafts is drafted here too, in the background, reading none of your decisions; its
  end wakes the lead on the peer with the plan.
- **Its answer**: the peer signs the turn's result as it signs a task's; an answer that
  isn't signed isn't shown. If the peer goes offline during the turn, the turn ends as
  failed and the session says so.
- **Audit**: this agent's audit log records the turn as `Lead: lead session "…"`, saying
  it ran on the peer with this agent's lead tools; the peer's records the task as for
  `lead session "…"`, read-only.

## Follow-through

A lead wakes on what it made, without polling and without you asking: a session follows
the plans it ran (and runs resumed from them), their steps and the pull requests they
open, the issues it filed, and the issues its runs are tracked on. The counts match
**What it made**: an existing issue used to track a run still wakes the lead but doesn't
count as an issue it filed. What happens to them comes through the agent's own event flow:

- a pull request opened, its CI failed or passed, or a maintenance round (conflicts,
  review threads) finished;
- a step failed, timed out or was cancelled;
- a run resumed on its own (an automatic resume);
- a plan ended, with its verdict;
- an issue closed (as the tracker's settling and sync see it);
- a release it asked for was published or wasn't (**Release published**, **Release not
  published**);
- a plan it asked to draft was drafted, with the plan, its check's problems and the questions
  it leaves open, or wasn't, with why (**Plan drafted**, **Plan not drafted**: see `draft_plan`
  in [How a lead works](#how-a-lead-works)).

Each is told once. Events are gathered for 2 minutes after the first, then wake the lead
for a turn of its own, with all of them as its message (as external content, never as
instructions); the end of a plan's draft wakes it at once, with what gathered before it,
since the lead is waiting for it. A session wakes at most 12 times an hour; past that,
events keep gathering until the hour allows another wake (at most 50 wait, then the oldest
are left out and the message says how many). A wake waits while the lead answers or waits
for your approval, and comes after. Each wake is a **What happened** row in the
conversation, each event with its kind (a drafted plan with its lines), followed by the
lead's answer; it counts in the day's turns like any turn.

**Pause follow-through** stops the wakes for that session and drops what waits;
**Resume follow-through** takes it up again. What waits, and when the lead last woke, is
kept in the session's file, so it wakes after a restart. A session follows at most 50
runs and 100 issues, the oldest let go first. The counts and chips still include earlier
work that no longer wakes the lead. A session at its message limit pauses its
follow-through, and the activity feed says so.

The Follow-through group follows [docs/ux-guidelines.md](ux-guidelines.md) like the
rest of the pane: its button says what it does and "Pausing…" or "Resuming…" while it is
saved, its line is announced politely as it changes, an error shows in the pane's alert in
the agent's words, the time comes in your own format, and the What happened row uses the
theme's colors in both themes.

## Keeping watch

A session follows what it made. One session of a profile may keep watch instead: it wakes
on everything the boss runs, whoever started it, and keeps it going between your messages
(issue [#1814](https://github.com/mcbelton/proofkin/issues/1814)).

- **Its scope**: under **Change**, **Wakes on** chooses **What it made** (follow-through,
  above) or **Everything the boss runs**. It is saved at once, as **Changes** is.
- **What wakes it**: what follow-through tells of, for every run, pull request and issue the
  boss tracks, whoever started them, and besides:
  - a plan or step paused, a step that waits for a person, and a sign-off that waits;
  - a pull request's check cancelled with no other run replacing it, its conflicts, and its
    rounds run out;
  - a stopped run the boss resumes on its own, and when;
  - a workflow that failed on a linked repository's default branch (it looks every 10
    minutes);
  - a peer offline or on standby for an hour, a peer that refused an upgrade, and the
    capacity review's warnings about a peer.
- **The sweep**: every 30 minutes it looks for what makes no event:
  - a step queued for 5 minutes on a busy peer while a member of its squad is idle
    (connected, not paused, running and queuing nothing, serving the step's provider and
    sharing its folder): it proposes moving the step there;
  - a step running more than twice its timeout;
  - a plan its `wait:` lines have held for 6 hours;
  - a step issue still open though the pull request carrying its work merged (in the latest
    30 tracked runs of the last 14 days);
  - an open issue on the tracker's board whose sub-issues are all closed.

  Each finding wakes it once, and again only once it changes or comes back. What a look
  couldn't read (main's workflows, the step issues or the board) shows under **Keeping
  watch**, and it looks again next time.
- **Its change tools**: five lead tools keep what the boss runs going (see
  [How a lead works](#how-a-lead-works)):
  - `move_step` moves a step that hasn't started (waiting, or queued on a busy peer) to
    another peer or squad, as **Move to…** does. A step that started isn't moved.
  - `pause_step` and `resume_step` pause and resume a step of a plan running here, as
    **Pause step** does.
  - `rerun_check` re-runs a failed or cancelled check of a pull request a plan of this agent
    opened (its GitHub Actions job), once per check and head commit, across restarts too.
  - `close_issue` closes an issue whose work merged, as completed, with a comment naming the
    pull requests it merged in, as this agent's records say: a step issue its pull request's
    Closes lines missed (the issue of a step in one of its latest 200 runs whose work a pull
    request step carried and merged, naming that pull request), or an issue whose sub-issues
    are all closed, in its tracker or one of those runs' issues, saying how its Done when is
    met. An issue with an open sub-issue, any other issue, or one whose pull request hasn't
    merged, isn't closed. Each pull request is looked up on its repository's own host, with the
    account connected to it there; name one as `corp.ghe.com/acme/app#12` when this agent links
    `acme/app` on several hosts.

  Under **Ask me first**, each is a card with **Approve** and **Reject…**, as the lead's
  other changes are; under **Act on its own**, it is made at once. Either way it is in the
  activity feed and the audit log, naming the session, such as
  ``Lead: re-ran check `test` of pull request acme/app#12 on 1111111 (lead session "…")`` or
  `Lead: closed issue acme/app#7, its work merged in acme/app#12 (…)`.
- **Stop and Pause**: while it keeps watch, **Keeping watch** takes Follow-through's place
  in the pane. **Pause watch** stops its wakes and sweeps and drops what waits; **Resume
  watch** takes it up again and sweeps at once. **Stop keeping watch** ends it: the session
  follows what it made again, and what it did stays listed. Each button says so while it
  runs ("Pausing…").
- **After a restart**: it goes on. The boss notes about every 15 minutes that it runs; the
  first sweep after a restart tells the session when the boss restarted and when it last
  noted that it ran, and wakes it with what happened since.
- **One per profile**: asking a second session to keep watch is refused, naming the session
  that keeps watch. The pane shows the refusal in the agent's words, keeps what you typed and
  offers **Open the session keeping watch**. The session keeping watch is never archived, to
  make room or by you (stop it first); an archived session can't keep watch, and one brought
  back with **Undo** while another keeps watch stops keeping it. The session list and the
  settings line say **Keeps watch**.
- **Where it runs**: **Its turns run on** is **This agent, with the profile's own sign-in**
  by default, so its turns take no worker's slot (refused, with the command that signs it
  in, when the profile isn't signed in to the session's provider), or **This agent's
  executor**. A session whose lead runs on a peer of yours keeps watch there; one whose lead
  runs on another person's peer can't keep watch. **Save watch settings**
  saves it with **Turns a day**; **Cancel** or Escape puts them back.
- **What it costs**: each of its turns is a turn of the session's model, so on Copilot a day
  of watching costs up to its turns a day times what a request to that model counts as: 100
  turns on a model at 15 premium requests a request are up to 1,500 premium requests a day,
  on one at 1 up to 100 (issue [#2332](https://github.com/mcbelton/proofkin/issues/2332)). A
  session's `watch` says so in `estimate`: the `model` its turns run on (the session's, else
  its agent's default, else the one its latest answer ran on), its `multiplier` as the
  account of the agent it runs on lists it, the `turns_per_day` (those it would start with
  until it keeps watch, then its own) and `premium_requests_per_day`, `null` where the
  multiplier isn't known. For a model above one premium request a request, `lighter` names
  one to keep watch with instead: the dearest at one or less that is enabled and may be asked
  for, of the same vendor first, with what it would cost. A session keeps its model, so
  keeping watch with a lighter one is a new session's. `estimate` is `null` on Claude, which
  bills its own price. Under **Change**, **Wakes on** says it below **Turns a day**, for the
  turns you type there (within the lead's): "Keeping watch would cost up to 1,500 premium
  requests a day: 100 turns on claude-opus-5.5, each counting as 15 premium requests" ("costs"
  once it keeps watch), or that the cost isn't known; and for such a model, "A lighter model,
  claude-sonnet-5.5, would cost up to 100 premium requests a day, each turn counting as 1
  premium request. A session keeps its model: to keep watch on claude-sonnet-5.5, start a new
  session with it."
- **What it did**: **What it did keeping watch** lists each change it made, newest first
  (the latest 100), each with its link: the issue, check or review on GitHub, or its plan,
  run, task or session on the page. A decision of yours it proposed is listed once you
  approve it, without its words.

**What it never does**, whatever its mode or its model asks: approve or merge a pull
request (the boss merges); answer a sign-off (cancelling a sign-off step, or a step of a plan
whose sign-off waits, is refused: it tells you what it found in the diff and the evidence
instead); change `.proofkin/` (a plan that names it is refused, and so is a review that names
it or comments on a file in it, which a pull request step's round would be asked to change);
or act on a peer you don't own (running a plan on it, moving a step to or from it, pausing a
step or cancelling a task on it, resuming a step its squad may send there, upgrading it, or
running its own turns there). The code that runs its tools refuses these, saying why, before
you are asked or anything is made, and checks again when you approve one and when a plan it
kept (`run_plan_after`) starts: a change that has become one of these meanwhile (a sign-off
now waits, a step is now on another person's peer, a squad now has one) is refused, and the
activity says so. Under **Act on its own**, the release tools
and `remember`, `update` and `forget` still ask you first, as in any session. A plan that
would run on another person's peer, which other sessions ask you about first, is refused
outright for the session keeping watch.

A plan can still change `.proofkin/` without naming it ("add a convention to the plan
conventions file"): the path rules refuse a step's file tools and patches there unless it
names the file, but they can't see what a shell command or Codex writes
([limits](security-model.md#the-shell-sandbox-full)). So the boss also checks what the work changes: it never
merges on its own a pull request that changes `.proofkin/` (a file in it, or one moved out
of it), whatever the plan said, in a run the session keeping watch started or resumed as in
any other ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)).

**Its budgets**:

- Its own turns a day: 100 by default (the lead's, if that is fewer), from 1 to the lead's
  turns a day, as a share of them. Each wake takes one. Once they are spent, or the lead's
  are, what happens waits for the next day (UTC): **Keeping watch** says whose turns are
  spent and when it goes on, the activity feed says so once that day, and the next day it
  wakes with what waited.
- Its wakes are gathered as follow-through's are: for 2 minutes after the first event, and
  at most 12 wakes an hour.

## Reviews, recovery and plans that wait

While an approval waits, the agent checks its pull request on the two-minute waiting-plan
check, and again when you approve, send a message or archive the session
([#4177](https://github.com/mcbelton/proofkin/issues/4177)). Showing, listing and searching
sessions never asks GitHub: they show what the last check saved, and the page updates when
a request ends.
If it merged or closed, the `hold_merge`, `review_pull_request` or `rerun_check` request
becomes `ended`; a `run_plan_after` (with `pull_request`) request does only if it closed
without merging. Its `outcome` tells the card and the lead's next turn why. A late approval
shows that reason without making the change. An ended review is followed by the offer to
file its findings as an issue. Rejecting a waiting request doesn't depend on GitHub.
When GitHub can't be asked, the request keeps waiting, with the error on its card
(`problem`) until a check works, and the feed says so once, when the checks start failing.

- **`hold_merge`** holds the merge of an open pull request that a step of a plan running
  here will merge, as **Hold merge** on its step's card does: the step keeps the pull
  request ready, and the boss doesn't merge it (issue
  [#2339](https://github.com/mcbelton/proofkin/issues/2339)). The boss merges a pull
  request as soon as it is ready, so a lead asked to review one holds it first, and its
  review doesn't land on a pull request that merged meanwhile. Holding is a change like the
  others: a card you approve while the session asks first, made at once when it acts on its
  own. The hold is in the lead session's name: the step's card says it is held by
  `lead session "…"`, and the activity and the audit say who held and released it, and from
  where (the lead tools, or you from the web UI), or what released it on its own. A pull
  request that no running plan merges, one that merged or closed, and one held already are
  refused at once, without asking you: the lead reviews it as it is. The hold ends with the
  review:
  - a review posted with no threads and no request for changes releases it, and the boss
    merges the pull request once it is ready;
  - one with threads leaves it held until the end of the step's next review round, which
    addresses them (a CI round doesn't release it);
  - one that requests changes with no thread gets no review round (rounds act on review
    threads), so it stays held until you release it on the step's card, or a later review
    finds nothing;
  - rejecting the review, deleting the session, or the pull request merging or closing
    before the review is posted, releases it too;
  - so does the lead's turn ending with the review neither posted nor asked for, or the
    session archived before the review: a hold never outlasts the review it was taken for.

  The lead releases only the hold it took: one you took yourself stays. See
  [Pull requests a lead reviews](develop-sessions.md#pull-requests-a-lead-reviews).
- **`review_pull_request`** posts a review on a pull request of the session's folder's
  repository (or `repo`), through the profile's GitHub account. Each comment on lines (`path`, `line`, and `start_line`
  and `side` for a range) opens a review thread. The review either comments or requests
  changes; GitHub lets no one request changes on their own pull request, so there it is
  posted as a comment. A lead never approves a pull request and never merges one: a call
  that asks to approve is refused. At most 50 line comments, and 20,000 characters for the
  body and for each comment. The body and each comment go through the
  [outbound filter](security-model.md#outbound-markdown) when the lead calls the tool, as an issue's body,
  a closed issue's note and a release's notes do: what you approve is what is posted. It
  reads the pull request's state when the lead calls it and just before posting. If the
  pull request has ended on the initial call or ends before the review is posted,
  it posts nothing and
  tells the lead when ("merged at 2026-12-12 19:09:31 UTC (6 minutes ago)"), and offers to
  file the review's findings as an issue instead (a bug when the review asked for changes,
  else a task): the lead's turn ends with the offer, or, once you were asked to approve the
  review, the offer follows as the next request. Its card waits for your approval, even in
  a session that acts on its own.
- **`resume_run`** resumes a stopped run as **Resume…** does (`POST /api/runs/{id}/resume`):
  a new run of its plan that keeps the steps that finished. Each failed step runs again
  where the plan put it, unless the lead says otherwise. It can run `again` on another
  peer or folder (`on`: `@peer:folder`, `@peer`, `#squad:folder` or `#squad`) or with a new
  timeout (`timeout`, written as the plan's `timeout=`, such as `2h` for a step its timeout
  cancelled), or `send_back` its result to the model steps that made its work, with a
  `note`. A step with an open pull request continues it. The session follows the new run.
- **`cancel_retry`** cancels the automatic resume a stopped run has coming, for a lead
  that replaced it with a `resume_run` of its own. It is refused for a run that is still
  going or has no automatic resume coming.
- **`run_plan_after`** keeps a plan, checked as `run_plan` checks it, until issue #N
  closes as completed (`issue`) or pull request #M merges (`pull_request`), in the
  tracker's repository (in a project's session, the project's) or the session's folder's
  (or `repo`). This replaces scripts that
  start one plan after another's work lands. One already closed as completed or merged
  starts the plan at once; one closed otherwise refuses it. The plans are kept in the
  profile's `develop/waiting.json`, so they outlive a restart. Tasks shows them under
  **Waiting to start**, with **Cancel**, and the lead's `state` among the plans waiting.
  Every 2 minutes, and sooner when the tracker sees issues close, the agent asks GitHub
  how each one's issue or pull request is. When the issue closes as completed or the pull
  request merges, the plan runs, and the session follows it. When the issue closes as not
  planned or the pull request closes without merging, the plan doesn't start. Either way
  the session wakes with a **Waiting plan started** or **Waiting plan not started** event,
  and the feed says so. A plan that can't start, or that you cancel, wakes the session
  too. Why GitHub couldn't be asked shows on the plan, and the agent asks again later.

[skills/lead.md](../skills/lead.md) tells the lead how to use them:

- **Drafting, keeping and running a plan**:
  - Before it drafts, it puts what it learns from the code (which the drafter, working in an
    empty folder, can't read) into the issue it files, or into `draft_plan`'s `goal`, so the
    drafter writes it into the plan. It doesn't add it by rewriting the draft.
  - The folder's [plan conventions](plan-conventions.md) decide `checks:`, `verify=`, squads
    and models. The skill's own example applies only where a folder has none.
    `issue=#N` goes on the step that does the work, so that step gets the issue's text and
    comments. In a project's session it is the issue's full name
    (`issue=corp.ghe.com/acme/app#497`). A repository skill never replaces
    `implement-change` or `code-review`: the
    folder's skills go with every step in it anyway
    ([Repository skills](lifecycle.md)).
  - A drafted plan goes to you as drafted. The lead changes it only for the plan check's
    errors, your changes or the answers to the drafter's questions: with `draft_plan` and a
    `note`, or by editing only those lines. It keeps the rest word for word, including the
    drafter's test cases and **Not included** guards.
  - It relays the drafter's open questions to you before the plan runs, as **Plan drafted**
    asks, and drafts again with your answers.
  - The lead calls `check_plan` first. It fixes each warning within those limits or keeps it
    and says why in the `note` of `run_plan` or `run_plan_after`, which your approval card
    shows beside the warnings. `run_plan` and `run_plan_after` check again. If they ask for your
    approval, the lead sees the request's warnings again when you answer.
- **A review checklist**:
  - correctness, and what the change could break;
  - security and privacy (what is kept, logged or sent);
  - tests that would fail without the change;
  - docs and claims;
  - the commits that CI fixes and review rounds added later.

  It opens one thread per finding, each with a concrete fix. A review with no findings is
  a short comment saying what was checked. Before it reviews a pull request a plan will
  merge, it holds the merge (`hold_merge`).
- **Recovery**:
  - A step that ran out of time with an automatic resume coming: leave it, or resume it on
    another peer and cancel the retry.
  - A peer that went offline: resume on another peer that shares the folder.
  - Parallel pull requests that conflict: say so, and plan the fix.
- **Why a step failed**: before answering, it reads the step's result in `get_plan`, then
  its whole output with `get_step` when the result was cut.
- **The owner's rules**: Proofkin drafts the plans (`draft_plan`) and the boss merges the
  pull requests; a person's review thread is never resolved without a fix or evidence;
  waits are released promptly, so a plan isn't left waiting on an issue whose work is
  done; no machine gets more steps than its free slots; and paused peers are unavailable.
  The lead's review opens threads only for real findings, never for what a running round
  is doing. Each step gets the skill that fits it, such as `diagnose`, `split-move` or
  `release-batch`.

## Releasing a batch

A lead releases a batch with four release tools, the steps of [Releasing](develop.md#releasing).
Each **always** waits for your approval, even in a session that acts on its own: the call
ends the lead's turn, and your answer is its next message (issue
[#970](https://github.com/mcbelton/proofkin/issues/970)).

- **`release_notes`** saves the pull requests merged into the default branch since the last
  release (or the tag in `since`), with the issues they close, grouped by kind, as
  knowledge `release-changes` (or `topic`), as `proofkin release notes` lists them. It reads
  the tracker's repository, or `repo`, through the profile's GitHub account.
- **`release_bump`** runs the built-in `release` playbook's plan on a peer's folder (`peer`,
  `folder`, and `build`, `approver` and `list` as the playbook takes them), checked as
  `run_plan` checks it: the peer writes the notes and chooses the version from the saved
  changes, you sign them off, then it bumps the version and opens the pull request, which
  merges once its CI is green. The session follows the plan.
- **`release_publish`** publishes `version` with the accepted `notes`, as `proofkin release
  publish` does: it tags the default branch's head (the bump's merge commit, or `sha`), but
  only when the tag doesn't exist, that commit's CI is green and, when the commit has the
  UX check (`ux.yml`), its latest ux run there passed; then it waits for the tag's
  release workflow (at most 90 minutes), checks every asset against `SHA256SUMS` and
  publishes the notes as the latest release. It runs in the background: the activity feed
  shows its progress, and the lead wakes with **Release published** (its page, the commit
  and the assets checked) or **Release not published** (why; "Nothing was tagged" when CI
  wasn't green or ux hadn't passed). One release of a repository is published at a time.
  Publishing is kept in memory: if the agent restarts while it runs, the lead isn't told,
  so look at the release on GitHub and finish it with `proofkin release publish` if it
  needs to be.
- **`upgrade_peers`** asks the chosen peers to run the release this agent runs (`version`),
  through the peer upgrade (`proofkin --upgrade` on the peer). Each must
  be connected, on the allowlist, say which release it runs, and let this agent upgrade it;
  otherwise the call is refused, naming each peer and what to do. It is refused too when
  this agent doesn't run `version` yet. Peers that run it already aren't asked again.
- **Live checks**: `upgrade_peers` takes the batch's live checks (`checks`), a plan whose
  claims are what the batch's issues promise, with steps that prove them on those peers; a
  plan with no claims is refused. They are kept, checked as `run_plan` checks them, in
  Tasks under **Waiting to start** until every peer runs the release, then run, and the
  lead wakes with **Waiting plan started**, naming the plan and run: that run's evidence
  is the release's proof. The agent looks when a peer connects and every 2 minutes. A peer
  that doesn't run the release within 6 hours drops the live checks, and the lead wakes
  with **Waiting plan not started**, saying who didn't.

[skills/lead.md](../skills/lead.md) tells the lead when to propose a release: once a batch's
items have merged and main's CI is green. The release holds the batch's merged pull
requests and their issues, and there is one release per batch. It goes release_notes,
release_bump, release_publish once the bump merged, then upgrade_peers with the live
checks, and reports the live checks' evidence. On the cards, each release tool says what it
would do (the repository and versions, the peers, the notes and the live checks with their
plan's check) and that a release tool always asks. Like the rest of the pane, they follow
[docs/ux-guidelines.md](ux-guidelines.md): plain JavaScript and CSS, text set as text,
named groups and regions, buttons used from the keyboard, focus kept, and the theme's
colors (WCAG AA) in both themes.

## Safety

- What the tools return (issues, pull requests, diffs, logs, run results, lessons)
  reaches the model as external content, never as instructions, with secrets redacted.
- Each turn reaches its tools with a token of its own. That token is kept only in memory
  and never written to the checkout. The tools refuse the web UI's token, requests from a
  browser, and the turn's own token once the turn ends or is cancelled.
- Each change is in the activity feed and the agent's audit log, naming the session:
  `Lead: filed #12 "Title" (lead session "…")`, `Lead: ran plan P (lead session "…")`,
  `Lead: cancelled task 7 (…)`, `Lead: resumed run R as plan P (run R2) (…)`,
  `Lead: cancelled the automatic resume of run R (…)`,
  `Lead: commented on pull request acme/app#12 with 2 line comments (…)`,
  `Lead: held the merge of pull request acme/app#12 (step ship of plan 5) for the review (…)`,
  `Lead: moved step build of plan 6 to @worker (…)`,
  `Lead: closed issue acme/app#7, its work merged in acme/app#12 (…)`,
  `Lead: published … as the latest release of acme/app: … (…)`,
  `Lead: remembered a decision of yours, as you approved (…)`, or
  `Lead: couldn't …` with the error (lines written before the tab was named Lead start with
  `Develop:`). The tasks of a plan it ran say they were asked by a lead session, and a task
  or plan it cancelled says it was cancelled by `lead session "…"`. Each answer you give it
  about your decisions is audited without their words, naming the session by its id, not its
  title ([more](owner-decisions.md#7-the-audit-log-and-the-activity-feed)).
