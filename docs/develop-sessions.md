# Keeping lead sessions

How an agent keeps the [lead sessions](lead-sessions.md#the-lead-tab) of its **Lead** tab,
the list that shows them, and the API the list reads them through. It also says what each
turn cost and called, how the changes you approve are made, how a lead drafts plans in the
background, and how it holds a pull request's merge while it reviews it.

## The list

The Lead tab lists its sessions beside the conversation, in at most a quarter of its room
(180 to 280 px), so the conversation takes most of the pane; when the conversation has little
room (a narrow window, or wide side panes), the list moves above it. The list and the
conversation share the tab's height, each scrolling in itself, so under a tall message box
neither spills over it. **New session** heads the list. Pinned sessions come first, then the
latest active. Each session shows:

- its title, the lead's summary or yours: click it to open the session;
- its folder (and the peer its lead runs on, if any) and when it was last active;
- **Pinned**, **Archived**, **Answering** while its lead's turn runs, or **Needs your
  approval** while the lead waits for you.

Under it:

- **Rename** edits the title in place: **Save title** (or Enter) saves it, **Cancel** (or
  Escape) leaves it. A title the agent refuses (empty, or over 80 characters) says why under
  it, keeping what you typed.
- **Pin** keeps a session at the top and never archives it to make room; **Unpin** undoes it.
- **Archive** moves a session to the archive (not while its lead answers, drafts a plan or
  waits for you, nor while it keeps watch); an archived session has **Restore** instead.
- **Delete** removes the session at once. **Undo**, above the list, brings it back where it
  was for ten minutes.

**Search sessions** finds sessions, archived ones too, whose title or messages have the words
you type, once you pause typing (or press Enter): each says whether its title has them and
how many of its messages do, with the latest one's words around them. Clear the box to see
the list again.

Under the search box, the list says how many sessions are kept here and that the least
recently active is archived past that. **Show archived sessions** lists them. An archived
session opens to be read; to talk to its lead, restore it.

## A new session's lead

**New session** starts with the lead settings the last session started with: **Provider**,
**Runs on**, **Model**, **Reasoning**, **Folder** and **Changes**. This browser keeps them
when a session starts. What you change is yours from then on, and a model or reasoning is
kept only with the provider it was chosen for.

Once the session has started, its settings fold into one line above the text box: provider,
where it runs, model, reasoning, folder (and project) and **Ask me first** or **Act on its
own**, as in "Copilot · belton-devbox-office · claude-opus-5.5 · high · proofkin · Ask me
first" (on a narrow screen it wraps rather than being cut, and its tooltip has it too).
**Change** opens them again:
**Changes**, saved at once, and the lead the session keeps, in words (a session keeps its
lead: **New session** starts one with another). **Done** folds them. Opening another session
folds them too. The help text, what a lead does and what each setting means, is under
**About**.

**Runs on** lists a peer that is paused (by you or its owner) or offline (on standby, or not
connected) as "worker (paused)" or "worker (offline)", and can't choose it: a paused or
offline peer takes no lead turn. It never chooses one by default, even the peer the last
session ran on; the new session then runs on the first agent that is ready, in its default
folder there.

`GET /api/develop/sessions` lists those peers in `peers`: each has its `name`, the
`providers` it leads with, its `folders` linked to a repository and its `state`: `ready`,
`paused` or `offline`. A trusted peer that a session ran on and that isn't connected now is
listed `offline`, with the providers its sessions used and no folders.

A lead runs on this agent with the profile's own sign-in to Copilot or Claude, even when the
agent serves no tasks (started without `--providers`, as a boss often is): each turn starts
that provider for itself, as drafting a plan does, and stops it when the turn ends. That
doesn't make the agent serve peers' tasks or change what it offers them. `here` in
`GET /api/develop/sessions` says whether it can (`available`), with which `providers` (the
first is `provider`), the models set for them (`models`) and those the profile's accounts
offer (`offers`, with `model_lists` while they load). When the profile is signed in to
neither (Codex alone doesn't count: its tasks can't use the lead tools), `why` says so and
`sign_in` is the command to run, such as `proofkin auth login copilot --profile boss`; a
session or turn on this agent is refused with it.

In the Develop tab, **Runs on** lists **This agent** first, before the peers, when the profile
is signed in to Copilot or Claude, and a new session chooses it; **Model** and **Reasoning**
list what the profile's account offers. **Reasoning**'s first choice says where the lead's
reasoning comes from when you pick none (issue
[#2332](https://github.com/mcbelton/proofkin/issues/2332)): "high (this agent's default)", or
on a peer "high (worker's default)", as **Models…** sets it, "The model's own default" when it
sets none, and so on (see [Models](accounts-and-profiles.md#models)). When the profile isn't signed in,
**This agent (not signed in)** is listed but can't be chosen, and below **Runs on** it says
why, with the command that signs it in.

## What each turn cost

Above each of the lead's turns, its line says what the turn used, as its provider reported
it (tokens in and out, premium requests, cost), then:

- on Copilot, what a premium request is for the turn's model: "each request to
  claude-opus-5.5 counts as 3 premium requests", from the multiplier the account of the agent
  the session runs on lists (this agent's, or its peer's while it is connected). Where
  Proofkin doesn't know the multiplier (the model isn't listed, is listed without one, or
  its peer isn't connected), the line says so rather than guess one;
- the session's total so far, up to and including the turn: its premium requests and cost
  where its provider reports them, else its tokens.

In `GET /api/develop/sessions/{id}`, each message that used something has `cost`: `session`,
the session's usage so far, and on Copilot `premium`, with the turn's `model` (the session's
when the provider named none, `null` when neither did) and its `multiplier` (`null` where it
isn't known).

## What keeping watch costs

A session that [keeps watch](lead-sessions.md#keeping-watch) wakes its lead up to its turns a day,
and each turn is a turn of the session's model (issue
[#2332](https://github.com/mcbelton/proofkin/issues/2332)). On Copilot, **Wakes on** under
**Change** says what that costs below **Turns a day**, for the turns typed there, within the
lead's:

- "Keeping watch would cost up to 1,500 premium requests a day: 100 turns on
  claude-opus-5.5, each counting as 15 premium requests." It says "costs" once the session
  keeps watch, and then counts the session's own turns a day. It changes as you type.
- Where Proofkin doesn't know the model's multiplier (as for the turns above), it says the cost
  isn't known, and doesn't guess one.
- For a model that counts as more than one premium request a turn, the lighter model it would
  suggest, with what that would cost: "A lighter model, claude-sonnet-5.5, would cost up to 100
  premium requests a day, each turn counting as 1 premium request." It is the dearest model at
  one request or less that is enabled and that the agent lets a session ask for, of the same
  vendor first. A session keeps its model, so this says to start a new session with it.

A Claude session shows neither: Claude bills its own price. The estimate is the session's
`watch.estimate` in `GET /api/develop/sessions/{id}`, with the `model`, its `multiplier`, the
`turns_per_day`, the `premium_requests_per_day` (`null` where the multiplier isn't known), and
`lighter`; it is `null` on Claude.

## What each turn called

Under each of the lead's answers, the lead tool calls its turn made are listed, folded, in the
order its model made them, each with its arguments and what it returned (cut to 4,000
characters). Every call that ran is listed (a turn runs at most 40), and up to 10 a turn that
were refused before they ran (issue
[#2326](https://github.com/mcbelton/proofkin/issues/2326)), so refused calls never push one
that ran off the list. Those that didn't answer are marked **failed**, with why:

- **Its tool failed**, or refused what it was asked: its error, as the lead was told.
- **It was refused before it ran**: a tool the lead tools don't have, or a call past the
  tool calls a turn may make (30 by default, up to 40: see
  [its budgets](lead-sessions.md#how-a-lead-works)).
- **The model stopped waiting for it**, as its MCP client does once its time for one call
  runs out: "read_pull_request timed out after 120 s: the model stopped waiting for its
  answer". The turn's status goes back to Thinking. The client may cancel the call instead
  of closing its request, and then the call goes on: a reason that isn't a timeout shows as
  "read_pull_request was cancelled after 45 s: …", in the client's words (secrets redacted),
  and if the call answers before the turn ends, its line also says what it answered, or how
  it failed, which the lead didn't read.
- **It was still running when the turn ended** (out of time, cancelled, or asking you to
  approve a change): "read_issue hadn't answered when the turn ended, 1200 s after it was
  called".

A turn on a peer lists each call as this agent ran it: the peer doesn't say when its model
stops waiting for one.

## Approving a request

If a pull request merges or closes before you answer, a request to hold its merge, post a
review or re-run a check ends automatically
([#4177](https://github.com/mcbelton/proofkin/issues/4177)). Its card says **Ended** and
why, the session no longer needs your approval, and the lead sees the reason on its next
turn. **Approve** checks again, even if the card still says it's waiting. If the pull
request has ended, you see the same reason and the change isn't made.
This doesn't start a turn or count as your rejection. You can still reject a waiting
request with a note. After a review ends so, the session asks whether to
[file its findings as an issue](#pull-requests-a-lead-reviews) instead.

A request to keep a plan until a pull request merges ends only if it closes without
merging. After a merge the request still waits, and approving it starts the plan at once.

When the lead asks for your approval (a decision to remember, a review to post, an issue to
close, a plan to run after one), the request is a card in the conversation, and **Approve**
makes the change (issue [#2349](https://github.com/mcbelton/proofkin/issues/2349)). This agent
makes it in a task of its own, not in your browser's request, so a change that takes long (an
issue to close while GitHub is slow) is never cut short by the page's wait:

- **Approving.** After any pull request check, the agent answers at once. The card says
  **Approving…**, all its buttons disabled, with a status that this agent is making the
  change and the lead is told what came of it. **Send** says the lead answers once it's
  made, instead of asking you to approve or reject. Closing the tab or losing the
  connection doesn't stop the change. An approval sent
  while the change runs is refused, so it is never made twice at once. The change holds the
  agent busy: a restart you ask for (`proofkin --upgrade`) waits for it ("waiting for 1
  approved Develop change"), and an upgrade isn't installed meanwhile, so the change is never
  cut short, made but not saved. While a restart waits, an approval is refused at once with a
  notice to approve it once the agent is back; its request keeps waiting.
- **Made.** What came of it is saved in the session, and the card shows it: **Approved**, with
  when, the outcome and nothing left to answer. The page reads the session again when the event
  stream says it changed, and again after the agent's answer to your approval, so a change made
  at once doesn't leave **Approving…** on the card. The outcome is the lead's next turn.
- **Failed.** The request keeps waiting, with the agent's error saved on it. Its card shows
  "Approving it failed: …" as an alert, and **Try again**, which approves it again as you did:
  as the lead proposed it, or, for a decision you edited, in your words, which the card says
  ("Try again approves it as you edited it: …"). While it runs, the card says **Approving…**
  again, without the old error. The lead isn't told yet: approving it again makes the change,
  clears the error and tells the lead what came of it, and rejecting it tells the lead the
  error. A page opened since doesn't know your words: for a decision it offers **Approve** and
  **Edit decision…** again, with the lead's.
- **Rejected.** Rejecting needs no change, so it answers with its outcome.

A request to run a plan after an issue or pull request is done, once approved, says "You
approved it" with when, and **Show in Tasks** (issues
[#2332](https://github.com/mcbelton/proofkin/issues/2332) and
[#4024](https://github.com/mcbelton/proofkin/issues/4024)): while the plan waits, it goes to
its exact entry under **Waiting to start**; once the plan ran, to the plan's card, whether it
ran at once (its issue had closed already) or later, as the session's **Waiting plan started**
event says.

In a long conversation, open just the lead's request with **Show message**: the agent sends
the link's target with it, worked out from the whole conversation, so your answer and the
start event needn't be open or on the same page, and no other request is made for them. The
target is small (the waiting ID or the plan's number, never the plan, tool results or
events); those are read when you open them. The card is drawn again when the plan starts or
the waiting list changes, without collapsing, and a reload shows the same link. **Cancel**
removes the waiting link.

A waiting ID is exact. A start isn't: its event names the issue or pull request, not the
entry. If the session kept two plans for the same issue or pull request, even one the lead
kept on its own, neither links to a started plan. Rejected and failed requests have no link.

Answering a request from the page has the 10-minute limit of requests known to be slow, not
the 15 seconds of an ordinary one: the page still waits a minute on without cancelling it, and
at 10 minutes it stops waiting and says **The request took longer than 10 minutes.**

## Pull requests a message names

GitHub numbers a repository's issues and pull requests in one sequence, so `#2325` in a
message may be either (issue [#2332](https://github.com/mcbelton/proofkin/issues/2332)). The
page links each `#N` of a message to the tracker's repository, and names it as what it is:
"Pull request #2325 of mcbelton/proofkin on GitHub" for a pull request, as the lead's cards
do, rather than an issue, and links it to the pull request's page.

This agent asks GitHub what each number is, in the background, with the profile's GitHub
account: up to 50 numbers in one request, once for each number, as long as the agent runs.
Until GitHub answers, a number is named an issue, as before; once it says a number is a pull
request, the page draws the session's messages again. A number GitHub couldn't be asked about
is asked about again 10 minutes later. Without a GitHub tracker, the page links no `#N`, and
nothing is asked.

In a session of a project, a `#N` is the project's (see
[Issues in a project's session](lead-sessions.md#issues-in-a-projects-session)). The page
links it to the project's repository, on that repository's own host, whether or not it is the
tracker's. When the project doesn't settle which repository it is in, the page links no `#N`
rather than another repository's.

A message mentions the `#N` the page links: `#` and a number of at most 9 digits that doesn't
start with 0, not inside a word, an address, an HTML entity or `owner/repo#N`, and not in
code. In `GET /api/develop/sessions/{id}`, `mentions_repo` is the repository its numbers are
of (`null` without a tracker; in a project's session the project's, as `host/owner/repo` when
it isn't the tracker's, and `null` when the project doesn't settle it), and each message but
an event (which shows as plain text) that mentions pull requests of it lists them in
`pull_requests`. The page names them so only while
`mentions_repo` is the repository it links `#N` to.

## Plans a lead drafts

A lead drafts a plan with `draft_plan`, as the Plan box drafts one (issue
[#2326](https://github.com/mcbelton/proofkin/issues/2326)): from a goal in plain words, from
an issue or an Azure Boards work item (`issue`), or from a plan and a note saying what should
change (`plan` and `note`), in the session's project unless it names another. The drafter
takes 10 to 30 minutes or more for a plan of several steps at high reasoning: longer than a
turn may run (20 minutes by default) and than the model's MCP client waits for one tool call.
So the draft runs in the background, and the lead doesn't wait for it:

- **The call answers at once.** `draft_plan` returns the draft's id (`draft`, with
  `drafting: true`), the `issue` it is for, when it `started` and a line saying what happens
  next, and the lead tells you it is drafting and ends its turn. No turn waits for the draft,
  so its time counts in no turn's minutes. What the draft needs first is checked before it
  starts, so the lead hears of a refusal in the same turn: the arguments, the project it
  names, the profile's sign-in to the session's provider, the model, and that this agent
  takes new work (it doesn't while a restart you asked for waits). What fails later, such as
  an issue that can't be read, ends the draft as not drafted.
- **The session says so.** While it runs, the session shows "Drafting a plan for #2324
  (started 18:48)" under the running turn's line ("Drafting a plan (started 18:48)" for a
  goal, or a plan to change), in a status that screen readers announce, whether or not a
  turn runs; several drafts share the line, separated by " · ".
  `GET /api/develop/sessions/{id}` has the drafts in `drafting`: each with its `id`, the
  `issue` it is for (none for a goal, or a plan to change) and `started_ms`. You may write to
  the lead meanwhile.
- **Its end wakes the lead.** The session's follow-through wakes the lead at once, not after
  the 2 minutes other events gather (the 12 wakes an hour still count), with what gathered
  before it. The **What happened** row says one of two things, as external content:
  - **Plan drafted**: how many tries it took (the model writes the plan again while its
    check finds errors, at most 3 tries, and once more for missing claims or a placeholder,
    as the Plan box's drafts do), what the check found (each error, warning and
    note, with its step), the questions the draft leaves open for you (issue
    [#2277](https://github.com/mcbelton/proofkin/issues/2277): what none of the goal, the
    issue and your decisions settles, which the lead asks you, then drafts the plan again
    with your answers in its note) and the plan whole, with its lines. A plan whose last try
    still has errors comes back with them. The plan comes whole up to 64,000 characters,
    with as many of the check's problems as fit beside it and its questions (the rest are
    left out, saying how many: `check_plan` lists them all), where other events are cut at
    1,000. A longer plan isn't
    given at all, so the lead never gets one cut short, which could still run as a shorter
    plan: it is told how long the plan is, and drafts it again with fewer or shorter steps.
  - **Plan not drafted**: why, with secrets redacted ("the model didn't answer: …").

  The lead then asks you to run the plan (`run_plan`: an approval card with the plan and its
  check, unless the session acts on its own) or drafts it again with the plan and a note, as
  you asked. The activity says how each draft ended: `Drafted a plan with copilot's model in
  2 tries for lead session "…": 0 errors, 1 warning`, as it does for the Plan box's, or
  `Lead: the plan for #2324 wasn't drafted (lead session "…"): why`. A plan drafted is in
  the audit too, by the lead session.
- **Limits.** A session drafts at most 3 plans at once, and one at a time for an issue:
  `draft_plan` refuses more, saying why (for an issue, which draft and since when). It
  refuses too while the session's follow-through is paused, since the draft's end couldn't
  wake the lead: **Resume follow-through** first. A draft that ends while it is paused is
  dropped with what waits, and the activity says the lead wasn't told.
- **Restarts and deletion.** A session isn't archived while its lead drafts a plan, and the
  draft holds the agent busy, as the Plan box's does, so a restart you ask for waits for
  it. If the agent stops anyway, the session keeps the draft, and once the agent is back the
  lead wakes with **Plan not drafted**: "the agent stopped while it was being drafted".
  Deleting the session stops its drafts, so they keep neither the model nor the agent busy;
  if you undo the deletion, the lead wakes with **Plan not drafted**: "this session was
  deleted while it was being drafted, which stopped the draft".
- **On a peer.** When the lead's turn runs on a peer, the draft still runs on this agent, as
  the Plan box's does, but the drafter reads none of your decisions: the plan goes back to
  the peer's model.

## Factory agents a lead recommends

When you describe work in a lead session, **Suggest an agent for this work** asks the
[agent factory](agent-factory.md) whether an agent you already have fits it (issue
[#3047](https://github.com/mcbelton/proofkin/issues/3047)). You ask for it; the lead doesn't
ask on its own, and isn't told of it. It is a suggestion in the conversation: the
conversation, the session and its ordinary workflow go on as they did, and you may ignore it
and keep talking.

- **The factory's matching rules.** It matches by the reuse rules of
  [#3046](https://github.com/mcbelton/proofkin/issues/3046)
  ([from Lead](agent-factory.md#from-lead)): each sentence of your
  goal is a need, covered by the requirements of an agent's release that say it, which its eval
  cases prove. Only a release this owner's agent evaluated and the owner authorized is usable.
  Retired agents, releases that don't verify and releases you didn't authorize (another key's,
  rejected or waiting for a sign-off) are never offered; drafts aren't agents yet.
- **A match.** When exactly one usable release covers every need with no caveat, it is
  recommended by name and release, with what it covers, by which requirements, and the
  evaluation its release passed.
- **A choice.** When several cover it, or none wholly, none is picked: the candidates are
  listed best first, each with what it covers, what it doesn't and why, and what stands before
  its use (an evaluation here, a sign-off, a deprecation). You may use one that may be used
  now, or draft a new agent instead.
- **No match.** When no agent fits, it says so and offers a draft prefilled from your goal, so
  you needn't describe the agent again. The draft is the factory's ordinary
  [draft](agent-factory.md#2-templates-and-drafts): checked, with nothing granted, offered or
  released by it.
- **Your choices.** **Use…** and **Create draft…** each ask you to confirm first, saying what
  then happens. **Dismiss** answers the suggestion and nothing else: no draft is made, no work
  is assigned, and the agents it offered aren't suggested again in that session.
- **Nothing happens without your confirmation.** It creates no draft and assigns no work to an
  agent until you confirm, and a confirmation does one thing, the one it named. It never grants
  access, releases an agent or deploys one by itself: a draft is still evaluated, released with
  the sign-offs it needs and deployed by you, as in the factory
  ([releases and approvals](agent-factory.md#8-releases-and-approvals)). Text in the goal or in
  an agent's description is data, and can't confirm anything for you.
- **Errors.** When the agent you chose can no longer be used (a newer release replaced it, it
  was deprecated or retired, or its release no longer verifies or isn't authorized here since
  it was suggested), or the draft can't be created, the card says what failed and what to do
  next, in the factory's own words, and keeps your goal. The release or draft you chose is
  shown with **Open in the Factory**.

See [An agent for the work](#an-agent-for-the-work) for the card and the API, and
[trust](trust.md#untrusted-text) for the confirmation rule.

## Pull requests a lead reviews

Asked to review a pull request, a lead may take a few minutes to read it and write its
review, and the boss merges a pull request as soon as it is ready. So a review could land on
a pull request that had already merged (issue
[#2339](https://github.com/mcbelton/proofkin/issues/2339)). The lead holds the merge while
it reviews, and a review that comes too late isn't posted:

- **The lead holds the merge first.** Asked to review an open pull request that a step of a
  plan running here will merge, the lead first calls `hold_merge` (`number`, and `repo` when
  it isn't the session's folder's). It holds the step's merge as **Hold merge** on its card
  does: the step keeps the pull request up to date and ready, and the boss doesn't merge it.
  - It is a change like the others. While the session asks first, an approval card ("Hold a
    pull request's merge") names the pull request and says what the hold does and what
    releases it, and nothing is held until you approve it; when the session acts on its own,
    it is held at once.
  - The hold is in the lead session's name: the step's card says **Merge held**, held by
    `lead session "…"`, with **Release hold…**, the **Merging** card in Settings lists it,
    and the activity and the audit say who held it and released it, and from where (`Merge
    held by lead session "…" from the lead tools: step ship of run …`). A release names what
    released it: the lead's review (`… by lead session "…" from the lead tools`, or `… by
    lead session "…" (its pull request closed before the review) from the lead tools`), you
    (`… by you (rejecting lead session "…"'s review) from the web UI`, `… by you (deleting
    lead session "…") from the web UI`), or what released it on its own, from no place (`…
    by lead session "…" (step ship's review round ended)`, `(its turn ended without the
    review)` or `(its session was archived without the review)`).
  - A pull request that no running plan merges, one that merged or closed, and one held
    already are refused at once, without asking you: the lead reviews it as it is, and a hold
    someone else took stays theirs.
  - A run that resumes the held one, whether by the lead's `resume_run`, your **Resume…** or
    an automatic resume, keeps the hold, with the same who, from where and since when. The
    audit says it carried over from plan N's run, and the boss merges only once a person
    releases it; the lead's review round doesn't release a hold that carried over. If it
    can't be carried over, the resumed pull request step holds its merge itself and says why
    ([more](troubleshooting.md#holds-on-a-resumed-run)).
- **The hold ends with the review.** The merge stays held while you read the review's card.
  Once the review is posted:
  - with no threads and no request for changes, the hold is released, and the boss merges
    the pull request once it is ready;
  - with threads, the merge stays held until the end of the step's next review round: the
    round addresses the threads, then releases the hold. Another round (CI, a conflict)
    doesn't. A review round already running when the review is posted counts as the next
    one: its end releases the hold, though it didn't address the review;
  - with a request for changes but no thread, no review round addresses it (rounds act on
    review threads), so the merge stays held until you release it on the step's card, or a
    later review of the lead's finds nothing.

  When no review round comes (the step's rounds are used up, say), the hold stays too, until
  you release it or a later review finds nothing. Rejecting the review releases the hold,
  and the lead is told so; so does deleting the session, and the pull request merging or
  closing before the review is posted (see below). A hold whose step ends is forgotten. Only
  the lead's own hold is released: if you release it and hold the merge yourself, yours
  stays. The holds are kept in the profile's `develop/holds.json`, so a restart keeps them.
- **The hold never outlasts its review.** A hold waits for its review only while one may
  come. When a turn of the lead's ends (it answered, failed, ran out of time, or you
  cancelled it) with the review neither posted nor asked for, the hold is released: the
  lead holds and reviews in the same turn, or, while the session asks first, reviews in the
  turn your approval of the hold starts (if that turn can't start, the hold is released at
  once). So is the hold of a session archived before its review. A hold whose review was
  posted stays for what the review left to address, as above.
- **The review reads the pull request's state when it runs.** `review_pull_request` asks
  GitHub how the pull request is when the lead calls it, even in a session that acts on its
  own, and just before posting an approved review. While the review waits for your
  approval, the agent checks it too, and a pull request that ended
  [ends the request](#approving-a-request). Whenever it ends before the review is posted:
  - nothing is posted, and the merge hold taken for the review is released;
  - the lead is told when it ended ("pull request acme/app#12 merged at 2026-12-12 19:09:31
    UTC (6 minutes ago), before the review was posted"), and its turn ends with an offer to
    file the review's findings as an issue instead;
  - the offer is a card that always waits for you, even in a session that acts on its own.
    It says which pull request merged or closed and when ("Pull request acme/app#12 merged
    at 7:09 PM (6 minutes ago), before the lead's review of it was posted, so the review
    wasn't posted: this files its findings as an issue instead"), then the issue: titled
    "Review findings on acme/app#12: …" with the pull request's title, a bug when the review
    asked for changes and a task otherwise. Its body says which pull request it was for and
    how and when that ended, gives the review's text and each comment under the file and
    lines it is about, and ends with a Done when: each finding is fixed, or answered with
    why it stands. Approve it and the issue is filed, as any issue the lead files is; reject
    it, with a note, and the lead is told;
  - when the pull request ends after the lead asked you to approve the review, the offer
    follows at once as the next request: the lead's next turn waits for your answer to it.

## Reading a large pull request

A lead reads a pull request of any size (issue
[#2406](https://github.com/mcbelton/proofkin/issues/2406)): one whose diff is too long to
read at once, it reads on a page at a time, or a file at a time.

- **Every file is listed.** `read_pull_request` lists every file the pull request changes,
  from every page of GitHub's files API (which lists 3,000 at most), each with its status,
  additions and deletions, as `files`, even when its diff is cut. A file GitHub gives no
  patch for (a binary file, or one too large) says `no patch`. A list longer than 20,000
  characters (some 250 to 400 files) can't fill the answer: `files` has its first page, and
  `files_note` says how many files the pull request changes and the call that lists the
  others (`"mode": "files"`, `"page": 2`), a page at a time.
- **The diff says where it stops.** Its `diff` is the files' patches, in that order, cut at
  the end of a line after at most 40,000 characters: fewer when the rest of the answer (its
  body, checks, failed job's log and threads) leaves less room in what one tool call
  returns, so the answer is never cut short of where the note says. `diff_note`, before the
  files, says whether the diff is whole, or where it was cut: in which file, after which
  line of its patch, which files it leaves out, and the exact `read_pull_request_file`
  calls that read the rest of that file and the next one, how to read each other, and the
  call that reads the rest of the diff a page at a time.
- **The rest of the diff, a page at a time.** With `"mode": "diff"` and no path,
  `read_pull_request_file` reads the pull request's whole diff, as `read_pull_request`
  starts it, in pages of at most 40,000 characters, each ending at the end of a line: each
  says which page it is, of how many, its lines, the files they are in, and the call that
  reads the next. `diff_note` names the page the cut diff goes on in, so a pull request is
  read whole in about a call per 40,000 characters of its diff, however many files it
  changes: 30 files with some 535 KB of patches take 13 pages after `read_pull_request`,
  where a file at a time takes a call a file at least.
- **A file at a time, a page at a time.** `read_pull_request_file` reads one file the pull
  request changes, by its path (`number`, `path`, `mode`, and `repo` when it isn't the
  session's folder's): its patch (`"mode": "patch"`), or the whole file at the pull
  request's head commit (`"mode": "head"`, up to 1 MB, as GitHub's contents API gives a
  file). A long one comes in pages of at most 40,000 characters, each ending at the end of a
  line (`"page": 2` for the second): each says which page it is, of how many, its lines, and
  the call that reads the next. A file GitHub gives no patch for is read whole at the head
  instead; a binary file isn't shown, and a file the pull request removes isn't at its head
  (its patch shows what it removed). A file neither mode reads (one it removes, or one over
  1 MB, that has no patch) is refused, saying so. With `"mode": "files"` and no path, it
  lists the files the pull request changes as `read_pull_request` does, a page of the list
  at a time: put together, the pages have every file once.
- **Only what the pull request changes.** It reads with GET requests only, through the
  profile's GitHub account, as `read_pull_request` does: the pull request's files, its head
  commit, and the file at that commit. A repository this agent doesn't link is refused
  before any request, and a path the pull request doesn't change is refused, saying which
  files it does change. Paths are compared exactly: one from the root (`/src/app.rs`),
  through `..` or `.`, or in other letter case is refused too.
- **Its files are listed once a turn.** Each call reads the pull request first, for its
  head and base commits, and a turn lists its files only once while they stay where they
  are: again once a push moves its head, or its base moves.

Each page is one of the turn's tool calls (30 by default, up to 40: see
[its budgets](lead-sessions.md#how-a-lead-works)): a lead reads the rest of the diff a page at a
time when the review needs most of the files, reads the source and its tests before
generated files, and its review says which files it didn't read.

## At hand and archived

An agent keeps at most 20 sessions at hand: those it lists, and whose lead takes turns.
Starting one past that archives the session least recently active, so none is dropped. A
session isn't archived to make room while it is pinned, while it keeps watch (see
[Keeping watch](lead-sessions.md#keeping-watch)), while its lead is answering or drafting a plan
(see [Plans a lead drafts](#plans-a-lead-drafts)), or while it waits for your approval; if
every session at hand is one of those, a new one is refused until you unpin, archive or
delete one.

An archived session keeps its conversation: you can read it, find it, rename it and delete
it, but its lead takes no turn and it follows nothing it made until you restore it.
Restoring it archives another if 20 are at hand. An agent keeps at most 1,000 archived
sessions; past that, a session that would archive another is refused.

The list says how sessions are kept (`kept`): `how` is `archive`, with how many are at hand
and archived, the most of each, and how long a deletion can be undone (`undo_ms`).

## Titles

A session's title is a short summary the lead writes. Until the lead has answered once, its
prompt asks it to end its answer with a line `Title: …`; that line names the session and is
left out of the answer. Before that, the title is your first message, cut short. A session
you named when you started it, or renamed, keeps your title. `named_by` says who named it:
`message`, `lead` or `owner`.

## What the list shows of a session

Each session in `GET /api/develop/sessions` (and in the archive and search results) has its
`title`, `named_by`, `folder` (and `peer`, when its turns run on one), `pinned`,
`archived_ms` (when it was archived), `last_activity_ms` (when its last message was written)
and `state`: `answering` while its lead's turn runs, `waiting` while the lead waits for your
approval, and `idle` otherwise. A session whose lead drafts a plan in the background is
`idle` too, as no turn runs: only its page says it drafts (see
[Plans a lead drafts](#plans-a-lead-drafts)).

## Deleting, with an undo

Deleting a session, at hand or archived, keeps it for ten minutes in case you undo it:
`POST /api/develop/sessions/{id}/undelete` brings it back where it was. After that it is
gone from the disk, whether you open Lead again or not: the agent removes it when its ten
minutes end, or as soon as it starts if they ended while it was stopped. The
[images](web-ui.md#attachments-in-a-message) sent with its messages, kept owner-only in the
profile's `develop/images/<session>`, go with it.

## A session's conversation stays its own

A lead reads its own session's conversation, never another session's. What carries over from one
session to the next is what you decide: the lead can propose to keep a decision of yours with
`remember` (or change one with `update`, or drop one with `forget`), and once you approve it on
its card, it is a line of [your decisions](owner-decisions.md), which the lead of every session
that runs on this agent reads first. That line says it was said in a lead session, never which
one or what else was said there. Archiving or deleting a session leaves the decisions you
approved in it.

## An agent for the work

In the Lead tab, once you've described the work in a message, **Suggest an agent for this
work** asks your Factory which agent fits it, by the factory's reuse rules
([#3046](https://github.com/mcbelton/proofkin/issues/3046)). Its answer comes as a card in the
conversation, after the messages said before it:

- The one release that covers every need shows its name, release, purpose, why it fits and
  what of your goal it covers, by which requirements. **Use *agent* *version*…** asks you
  first, then shows the release you chose and its plan step, with **Open *agent* in the
  Factory**, which opens its releases.
- When several may fit, or none wholly, the card lists them best first, each with what it
  covers, what it doesn't and what stands before its use. Each one you may use now has its own
  **Use *agent* *version*…**, and **Create draft…** drafts a new agent instead.
- When none fits, the card shows a new agent prefilled from your words: its name, what it is
  for and what it must do. **Create draft…** opens a dialog with the name filled in, which you
  can change. Nothing is created until you send it. The card then shows the draft, what is
  left to write before it can be evaluated, and **Open *name* in the Factory**.
- **Dismiss** answers the suggestion at once, and the agents it offered aren't suggested again
  in that session.

A refusal shows on the card or in the dialog, in the agent's words, with what to do next. The
dialog keeps the name you typed. The conversation's messages and the lead's turns are as they
were: the suggestion is yours alone.

The API does the same. A session asks the [agent factory](agent-factory.md) whether one of
your agents fits the work you describe in it: `POST /api/develop/sessions/{id}/factory`,
with `{"goal"}` or,
without one, your latest message. Each sentence of it is a need (`needs` on the suggestion),
matched as [from Lead](agent-factory.md#from-lead) says. Each agent offered shows as
`{agent, version, title, purpose, standing, usable, covered, gaps, notes, evaluation,
evaluated_here, pass_rate, cases, why}`: `standing` is `usable`, `needs-approval` or
`needs-evaluation`, `usable` whether you may use it now, `covered` the needs it covers
(`need`, `by` its requirements, their `pass_rate` in percent), `gaps` those it doesn't with
`why`, `notes` what stands before its use, and the evaluation its release passed. The
session's `factory.suggestion.offer` is one of:

- `{"kind": "agent", ...}`: the one usable release that covers every need with no caveat.
- `{"kind": "choice", "agents", "draft"}`: several fit, or none wholly, best first (at most 5),
  with a new agent prefilled from the goal.
- `{"kind": "draft", name, title, purpose, requirements}`: none fits; a new agent prefilled
  from the goal, a name from its first words that no agent, draft, profile or peer has, its
  first sentence as the purpose, and its sentences and list items as requirements (at most 10).

You answer a suggestion by its `id`:

- `POST .../factory/use` with `{"suggestion", "confirm": true, "agent"?}` uses an agent: the
  one picked, or `agent`, one of a choice's that you may use now. It checks the release again
  by the same rules (still the active one, verified, evaluated and authorized here), records
  your choice, and answers the plan step that runs it (`step`, such as
  `agent=fin-analyst@1.0.0`).
- `POST .../factory/draft` with `{"suggestion", "confirm": true, "name"?}` creates the draft of
  a choice or of a suggestion that found none in your factory, by `name` if you give one: it
  asks for read-only access, you alone accept its releases, and it has no eval cases yet, so
  its `problems` list what is left to write before it can be evaluated. It answers 201 with
  `name`, `problems` and `draft`, where to read it.
- `POST .../factory/dismiss` with `{"suggestion"}` dismisses it; the agents it offered aren't
  suggested again in that session.

Without `"confirm": true`, using an agent or creating a draft changes nothing and says so. None
of these grant access, release or deploy anything. The suggestion stays on the session, which
only you read: it isn't a message, the lead isn't told of it and its replies are as they were.
Every refusal says what to do next: describe the work first, name the agent to use, pick
another name, or ask for a new suggestion when the agent's release changed or isn't usable here
any more, or the suggestion was answered.

## Search

`GET /api/develop/search?q=…` finds the sessions, at hand and archived, whose title or
messages have the words you give, whatever their case: the latest active first, at most 50
(`more` says whether there were more). Each has `session`, `in_title` (its title has them),
`messages` (how many of its messages have them) and `latest`: the latest of those messages,
with `at_ms`, `role` and `snippet`, its words around the match.

## The routes

| Route | What it does |
| --- | --- |
| `GET /api/develop/sessions` | The sessions at hand, with `kept`. |
| `GET /api/develop/archive` | The archived sessions, the latest changed first, with `kept`. |
| `POST /api/develop/sessions/{id}/title` | Renames a session: `{"title"}`, one line of at most 80 characters. |
| `POST /api/develop/sessions/{id}/pin` | Pins a session at hand, `{"pinned": true}`, or unpins it. |
| `POST /api/develop/sessions/{id}/archive` | Archives a session, `{"archived": true}`, or restores it, `{"archived": false}`; `archived` names a session archived to make room. |
| `DELETE /api/develop/sessions/{id}` | Deletes a session; the answer says how long it can be undone (`undo_ms`, `undo_until_ms`). |
| `POST /api/develop/sessions/{id}/undelete` | Undoes a deletion within ten minutes; 404 after. |
| `GET /api/develop/search?q=…` | Searches the sessions' titles and messages. |
| `POST /api/develop/approvals/{id}` | Answers a request for approval. If the approval check finds the pull request merged or closed, it returns `{"ended": true, "outcome", "session"}` with the reason. Otherwise an approval answers with `{"approving": true, "session"}`, the request `approving` in it, and the change is made in the background (see [Approving a request](#approving-a-request)); a second one while it runs is refused with 400, and a change that fails leaves the request waiting with its `error`. A rejection answers with its outcome. |
| `POST /api/develop/sessions/{id}/scope` | Starts or stops keeping watch; the session's `watch.estimate` says what it costs a day (see [What keeping watch costs](#what-keeping-watch-costs)). |
| `POST /api/develop/sessions/{id}/factory` | Suggests the proven agent that fits the work, or a new agent to draft: `{"goal"?}` (see [An agent for the work](#an-agent-for-the-work)). |
| `POST /api/develop/sessions/{id}/factory/use`, `/factory/draft`, `/factory/dismiss` | Uses the suggested agent or creates its draft, with `"confirm": true`, or dismisses it: `{"suggestion", "confirm"?, "name"?}`. |

Starting a session answers with the session, and `archived`: the session archived to make
room, if one was.
