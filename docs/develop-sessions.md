# Keeping lead sessions

How an agent keeps the [lead sessions](../README.md#the-lead-tab) of its **Lead** tab,
the list that shows them, and the API the list reads them through.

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
- **Archive** moves a session to the archive (not while its lead answers or waits for you,
  nor while it keeps watch); an archived session has **Restore** instead.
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
list what the profile's account offers. When the profile isn't signed in, **This agent (not
signed in)** is listed but can't be chosen, and below **Runs on** it says why, with the
command that signs it in.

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

## At hand and archived

An agent keeps at most 20 sessions at hand: those it lists, and whose lead takes turns.
Starting one past that archives the session least recently active, so none is dropped. A
session isn't archived to make room while it is pinned, while it keeps watch (see
[Keeping watch](../README.md#keeping-watch)), while its lead is answering, or
while it waits for your approval; if every session at hand is one of those, a new one is
refused until you unpin, archive or delete one.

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
approval, and `idle` otherwise.

## Deleting, with an undo

Deleting a session, at hand or archived, keeps it for ten minutes in case you undo it:
`POST /api/develop/sessions/{id}/undelete` brings it back where it was. After that it is
gone from the disk, whether you open Lead again or not: the agent removes it when its ten
minutes end, or as soon as it starts if they ended while it was stopped. The
[images](../README.md#attachments-in-a-message) sent with its messages, kept owner-only in the
profile's `develop/images/<session>`, go with it.

## A session's conversation stays its own

A lead reads its own session's conversation, never another session's. What carries over from one
session to the next is what you decide: the lead can propose to keep a decision of yours with
`remember` (or change one with `update`, or drop one with `forget`), and once you approve it on
its card, it is a line of [your decisions](owner-decisions.md), which the lead of every session
that runs on this agent reads first. That line says it was said in a lead session, never which
one or what else was said there. Archiving or deleting a session leaves the decisions you
approved in it.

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

Starting a session answers with the session, and `archived`: the session archived to make
room, if one was.
