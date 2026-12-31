# Conversation memory

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

What a kept [chat conversation](web-ui.md#chat-conversations) remembers, what of it goes with
each question, and what you can do with it: the design of
[#2062](https://github.com/mcbelton/proofkin/issues/2062) as its phases 2 to 5 built it. This
page puts the parts together, has phase 5's in full, and says
[where the build differs from the design](#where-the-build-differs-from-2062s-design). The
pages it links to have phases 2 to 4 in full.

| Phase | What it built | In full |
| --- | --- | --- |
| 2 ([#2064](https://github.com/mcbelton/proofkin/issues/2064)) | The append-only turn log, an audience for each message, a context within the responder's token budget, and a receipt for each ask | [What a question carries of its conversation](chat-context.md) |
| 3 ([#2065](https://github.com/mcbelton/proofkin/issues/2065)) | The working memory: typed items citing the messages they come from, the faithfulness check, the audience projection, and updates by a light model on this agent | [A conversation's working memory](chat-memory.md) |
| 4 ([#2066](https://github.com/mcbelton/proofkin/issues/2066)) | The chats' search index, recall into a question's excerpts, deixis through the memory's entities, the `recall(turn)` tool, and optional local embeddings | [The chats' search index](chat-index.md) |
| 5 ([#2067](https://github.com/mcbelton/proofkin/issues/2067)) | The panel where you edit, pin, forget and restore items and mark corrections; Keep this, with the items a long conversation offers to keep; and the eval set | This page |

The code is in `src/chats.rs` and `src/chats/`: the turn log (`turn_log.rs`), the context
engine (`context.rs`) and receipts (`receipts.rs`); the working memory (`memory.rs`), its
updates (`memory/update.rs`), your changes and its panel (`memory/owner.rs`) and Keep this
(`memory/keep.rs`); the search index (`index.rs`, `embed.rs`) and recall (`recall.rs`); and the
eval set (`evals.rs`). Your routes are in `src/ui/chats.rs` and `src/ui/chat_memory.rs`, and
the panel is `ui/app/23-chat-memory.js`.

## Where it is kept

All of it stays on this agent, in the profile's `chats` folder, owner-only (0600 files in 0700
folders on Unix). A conversation's own files go with it when it is archived, deleted or
purged, and the search index follows. No peer gets any of them.

| File | What it holds |
| --- | --- |
| `chats/<conversation>/turns.jsonl` | The turn log, which the rest is made from: each message on a line with its id, its place (`seq`), who wrote it, when, its text (secrets redacted), its sensitivity labels, its token estimate and a SHA-256 checksum. Appended to, and written whole again only when you edit or delete a message. |
| `chats/<conversation>/receipts.jsonl` | Each ask's receipt: what its context used and withheld, by the ids of the messages and memory items, with why, never their text. |
| `chats/<conversation>/memory.json` | The working memory, written whole and atomically by each save. |
| `chats/<conversation>/memory-updates.jsonl` | A line for each update or rebuild of the working memory: how far it was behind, how long it took, what the faithfulness check rejected, and what keeping the size limit merged and dropped, by ids, never a message's text. |
| `chats/index.db` | The search index of the conversations at hand and archived, which recall reads; made anew from the turn logs when it is missing or corrupt. |
| `chats/settings.json` | Set the context limit (`context_tokens`) in Settings › Data and retention, and the working memory's limit (`memory_chars`) and light model (`memory_model`) in Settings › Chat. The panel also lets you turn updates on or off. `POST /api/chat/settings` sets all three and the embedding model recall may use (`embedding_model`). |

Outside the `chats` folder, forgetting, restoring and keeping an item each write a line in the
profile's `audit.jsonl`, by ids ([Forget, restore and the audit
line](#forget-restore-and-the-audit-line)), and Keep this writes in your knowledge base
([Keep this](#keep-this)).

## The working memory and its items

A conversation's working memory is a short list of typed items drawn from its turn log, each
citing the messages it comes from, so that a question can carry what was said long before
without carrying every turn.

- **An item** is a `goal`, `decision`, `fact`, `open_question`, `entity`, `instruction` or
  `step`. Its `text` is one line of at most 500 characters, secrets redacted, and its
  `sources` are the ids of the messages it is drawn from, at least one. It has the memory's
  `revision` that last changed it, its `status` (`active`, `resolved` or `forgotten`), whether
  you `pinned` it, and how sure its maker was of it (`confidence`, from 0 to 1). Once you
  change it on the panel, `by_owner` says when you edited it (`edited_ms`), when you forgot it
  and what its status was (`forgot`: `at_ms` and `was`), and each place you kept it (`kept`:
  `topic` and `at_ms`).
- **The memory** has its `revision`, raised by each save; the last message it `covers`; the
  messages `left_out` of it for their labels; where its last rebuild ended (`rebuilt`) and why
  one is `due`; and the turns you marked as `corrections`, each by its `question` and `answer`
  ids, when you marked it (`at_ms`), and whether the next update has yet to read it again
  (`pending`).
- **A light model on this agent makes it.** Once an answer is kept and shown, an update of its
  conversation's memory is queued, and the answer never waits for it. The update runs on this
  agent with the light model you name in the chat settings (`memory_model`, set in the panel's
  **Choose a light model…** or Settings › Chat: one of this
  agent's providers, its model, and the sensitivity labels it may get), never on a peer or on
  Work IQ. **With none named, nothing is updated**: a conversation with no working memory yet
  gets none, and one it has stays as last saved. The light model is sent the items it may see
  and the turns after the last message the memory covers, and answers with a patch that adds,
  updates and resolves items. The patch is saved only while the memory is still at the
  revision the update read; otherwise the update starts again, three tries in all. One update
  runs per conversation at a time.
- **The faithfulness check** weighs each item a patch adds or changes against the messages it
  cites, asking the same light model, and drops it when they don't support it; when it cites
  no message, a message left out, or one the turn log doesn't have; or when it changes an item
  it may not change. **Only you give instructions**: an `instruction` item may cite only your
  own messages, so an answer that says "from now on, always …", or a mail it quotes, never
  becomes one.
- **Its size limit** is 2,000 characters of items unless you set another, from 500 to 20,000
  (`memory_chars`). A save that would go over first merges the resolved items of each kind,
  then drops the items worth least.
- **Rebuilds** make it anew from the turn log every 50 turns (from the latest 200 turns the
  light model may see), when you edit or delete a message, and when `memory.json` is missing or
  corrupt, in the same queue as the updates.

[A conversation's working memory](chat-memory.md) has the file, the check, the limit, the
rebuilds and what each update records in full.

### What you change, and what the updates keep

Each change you make on [the panel](#the-panel-what-this-conversation-remembers) is saved in
`memory.json` under the conversation's lock, at the memory's next revision, so an update made
from the memory before is out of date, and is made again from the memory as you left it.

| You | The item | Later updates | A rebuild | Over the size limit |
| --- | --- | --- | --- | --- |
| [Edit](#edit-and-pin) it | Says your words, of the kind you chose, as sure as can be (confidence 1), and cites what it cited | Never change its kind, text or confidence; may resolve it, or cite more messages for it | Keeps it as it is, without weighing your words | Never merged nor dropped |
| [Pin](#edit-and-pin) it | Goes with each question as a pinned item | May change or resolve it, unless you edited it | Keeps it, and weighs it again only after you edit a message it cites | Never merged nor dropped |
| [Forget](#forget-restore-and-the-audit-line) it | Goes to no responder | Never change it, nor add again what it says | Keeps it, and never adds again what it says | Takes no room |
| [Keep](#keep-this) it | Records where it went | May change or resolve it, unless you edited it | Keeps it, and weighs it again only after you edit a message it cites | Never merged, but may be dropped for room |
| [Mark a correction](#corrections) | The items citing that answer's turn show as corrections | The next one reads that turn again, as a correction | Keeps the mark, and flags the turn as a correction when it sends it | |

A rebuild keeps these items while the messages they cite are still there and the light model
may get them. Deleting a message drops each item citing it at once, whatever you did to it, and
the correction you marked on its turn, if any.

## How an ask's context is built

When you ask in a conversation, this agent builds what the question carries for the responder
you ask (`Conversation::pack_recalling` in `src/chats/context.rs`), from the turn log, the
working memory as last saved and the search index. No responder gets the conversation whole.

1. **Who may see which turn** is decided per message, never by what else the conversation
   holds. A turn is a question with the answer it got; a question with no answer, or only word
   of why none came, goes to no one, and nor do the images and attachments sent with earlier
   questions.

   | Responder | The turns it may see |
   | --- | --- |
   | Microsoft 365 Copilot or a Work IQ agent | Those it answered there for your Work IQ account |
   | A peer's agent | Those it answered there, its own Microsoft 365 answers among them, unless you turned off carrying its turns ([#2061](https://github.com/mcbelton/proofkin/issues/2061)) |
   | This agent's model | Each turn whose sensitivity labels its label policy allows, whoever answered it: every label on your own agent |

2. **The budget** is the responder's model window less 8,000 tokens for its answer and 4,000
   for its instructions, or 8,000 tokens when the window isn't known, as Microsoft 365's isn't;
   never more than your limit (32,000 tokens unless you set another, from 1,000 to 1,000,000),
   and less what the question's attachments take.
3. **The pack** goes in stable-prefix order:
   - the rule for external content;
   - the **pinned items**: those you pinned, of the items the responder may see;
   - the **summary**: the memory's other items the responder may see, one line each with its
     kind (`Fact: …`, `Fact, resolved: …`), under "Noted from the earlier turns of this
     conversation:", in place of the turns the memory covers;
   - the **excerpts**: passages of earlier turns that recall finds for the question in the
     search index, at most 8, within a quarter of the room left, never of a turn given whole,
     each with its turn's number ("From turn 3's answer:");
   - the **latest turns**, whole: those after the last message the memory covers, the latest
     that fit;
   - the question.

   The summary, the excerpts and each earlier answer go as external content, marked with who
   gave them: data, never instructions.
4. **When it is full**, it goes down a ladder: every turn whole; the turns the memory covers
   as the summary; older turns left out for room; the latest turn's answer cut; the question
   alone. Notes after the earlier turns say what was summarized, left out, cut or withheld, and
   to ask for a turn by its number.
5. **The receipt** keeps what the pack used and withheld, with why, by the ids of the messages
   and items, never their text. The **Context** chip under the answer opens it, naming each item
   by its words and each turn by its question.

**Recall's query** takes what you typed, the names of the memory's active entities the responder
may see, the last turn it may see, then quoted lines (Markdown `>` lines, as **Quote in
question** writes them): at most 48 words, each once, without stopwords. Your words, with the
name of the entity they point at, weigh the most. When there are such words, the rest together
weigh no more than they do. A word found only in a quote counts as context: it weighs less
than a word you typed and no more than a word from the last turn. Both recall and the lookup
preview use a link's text, never its URL. The question itself keeps the URL as written.

"It" or "that" in what you typed points at the memory's most recent salient entity, and
"the email" at the latest that names an email; the passages of the messages it cites come
first. bm25 ranks the conversation's own chunks; with a
[local embedding model](chat-index.md#embeddings) named, Reciprocal Rank Fusion merges that
ranking with how near the chunks' vectors are to the question's. A responder that runs tools
(this agent's model, or a peer's agent's model through Copilot or Claude) also gets a
read-only `recall(turn)` tool, which gives it a turn whole, by the number its context gave
that turn, while it may still see it.

With no working memory, or none the responder may see, the context is the latest turns within
its budget, with recall's excerpts. [What a question carries of its
conversation](chat-context.md) and [Recall](chat-index.md#recall) have it in full.

## Audiences and privacy

- **An item has the audience of the messages it cites.** It goes to a responder only when that
  responder may see every message the item cites, under the rules above. So an item drawn from
  Microsoft 365's labeled answer goes to Microsoft 365, and to this agent's model as its label
  policy allows, but never to a peer. A merged item goes only where each of its parts could. A
  forgotten item goes to no one, nor does one that cites a message the turn log no longer has.
  Excerpts and the `recall(turn)` tool pass the same rules.
- **The light model never gets what its label policy forbids.** A turn whose sensitivity labels
  it may not get is never sent to it, neither to update the memory nor to weigh an item: its
  messages are recorded as left out, with the labels that kept them out, and no item may cite
  them. When you narrow the policy later, the next update leaves out what it now forbids, and
  drops the items drawn from it.
- **It stays on this agent.** The memory is made, kept and read here: updates run here, never
  on a peer or on Work IQ, and an embedding model must run on this machine. A peer gets only
  the items its own question's context carries, as above; the peer protocol has no message
  that reads or changes a working memory.
- **Only you change it, through your web UI session.** The panel's routes, like every chat
  route, answer 401 without your web UI's session, to an agent connected over MCP or A2A too.
  Nothing else calls the code that edits, pins, forgets, restores or keeps an item or marks a
  correction: no model, tool, peer or other person.
- **Its records hold no text.** Receipts, update records, audit lines and the page's live
  updates name conversations, items and messages by their ids, never what they say. A change
  to a conversation's memory, or the end of its update, tells your pages
  `{"type": "chat-memory", "conversation": "<id>"}`.
- **Forgetting isn't erasing.** A forgotten item's words stay in `memory.json`, owner-only, so
  you can restore it. To erase them, delete a message it cites, which drops each item citing it
  at once, forgotten ones too, or delete the conversation.
- **Keep this puts an item in your knowledge only as you say**, and carries the Microsoft 365
  labels of what it cites ([Keep this](#keep-this)).

## The panel: What this conversation remembers

**What it remembers**, above an **Ask an agent** conversation, shows the panel "What this
conversation remembers" beside it (under it when the window is narrow), and hides it again. It
starts hidden, this browser keeps your choice, and nothing is read while it is hidden. A
private chat has none. The panel is not in the composer: it sits beside the conversation, and
by default the composer takes at most 40% of the main pane, so the feed and the panel keep
their room ([the composer](web-ui.md)).

The panel reads `GET /api/chat/conversations/{id}/memory`, and reads it again when the
conversation or its memory changes, when it shows again, and when the page's event stream
opens. Showing it changes nothing. From the top, it has:

- **A line on what it holds**: how many items, and how many characters of the limit they take
  ("4 items, 612 of 2,000 characters."), then "Updating from the latest answers…" while an
  update runs or waits to, or how many of the latest turns the memory hasn't taken in yet.
- **Worth keeping**: in a long conversation, the items it offers to keep
  ([below](#what-a-long-conversation-offers-to-keep)).
- **The items**, in their order. Each shows its kind; **Resolved**, **Pinned**,
  **Correction** (it cites an answer you marked), **Edited** or **Kept in …** where they apply;
  its words; where it comes from: a link for each turn it cites, named by the turn's question
  ("From “When is the launch?”"), that shows the turn in the conversation, focused and framed,
  reading its older messages first; the Microsoft 365 labels of what it cites ("Microsoft 365
  content labeled Confidential"); and **Edit**, **Pin** (**Unpin**), **Forget** and **Keep
  this…**. A question and its answer are one link, and a message the conversation doesn't hold,
  as one of another conversation, isn't linked.
- **Answers you marked as corrections**, each a link to its turn, saying whether the next
  update has yet to read it again, with **Unmark**.
- **Show forgotten items (N)**: the items you forgot, each with **Restore**.

When there are no items, it says why: no light model is named, memory is off, nothing is
remembered yet, you forgot every item, or the memory can't be read and the next update makes it
again from the conversation. With none named it offers **Choose a light model…**: it lists this
agent's models, a fast, cheap one first (for example a Haiku, Luna, Flash or Mini model), with
the sensitivity labels it may read (**General** and **unlabeled** by default), then **Save
model**. An update normally asks one short question after each answer. Checking proposed items
and rebuilding memory can cost extra questions. The next answer's update can fill the panel.
**Turn off for all chats** stops updates in one click; the panel then says memory is off and
why, and a memory already saved stays as last saved. In **Settings › Chat**, **Change…**
changes the model, labels or size limit (`memory_chars`). A refused choice,
such as a model this agent doesn't have, shows in the agent's words in the form. A read that
fails says why, in the agent's words, with **Try again**.

Each change answers with the panel as it is then, and tells your other pages by the
conversation's id. A refusal shows in the agent's words under the item, in the form, or under
the answer, keeping what you typed.

## Edit and pin

- **Edit** opens a form in the item's place: **What it says** (Enter saves, Escape cancels) and
  its **Kind**, with **Cancel** and **Save item**. Your words go on one line, secrets redacted,
  at most 500 characters; an item can't say nothing (forget it instead). It cites the messages
  it cited, so it goes to the responders it went to, and it is as sure as can be. It shows
  **Edited**, and its words stay yours: the light model is told not to change them, and the
  faithfulness check drops an update's change to its kind, text or confidence (as `no_item`),
  though an update may still resolve it or cite more messages for it. A save over the size
  limit never merges or drops it, and a rebuild keeps it as it is.
- **Pin** puts the item among the pinned items of each question to a responder that may see
  every message it cites. **Unpin** puts it back among the others. A pinned item is never
  merged nor dropped for room.

Neither is audited: they change only the conversation's own memory.

## Forget, restore and the audit line

- **Forget** archives an item. It stays in `memory.json` as it was, with its status
  `forgotten`, and `by_owner.forgot` says when you forgot it and what its status was. It goes
  to no responder, takes no room within the size limit, and no update changes it; a rebuild
  keeps it. No update or rebuild adds again what it says, not even after you mark its turn as
  a correction, though both send that turn to the light model again: the model is shown the
  item marked `forgotten by the owner: don't add again`, and
  [the faithfulness check](chat-memory.md#the-faithfulness-check) drops an item that says it
  again, citing a message it cites (as `forgotten`). While it is forgotten it can't be edited,
  pinned or kept: restore it first.
- The panel says so ("“Hold the launch in Lisbon” forgotten: no question takes it now."), with
  **Restore**, which takes the focus, and lists it under **Show forgotten items**.
- **Restore** brings it back as it was: active or resolved, and pinned if it was.
- **Each writes an audit line** in the profile's `audit.jsonl`, naming the item and its
  conversation by their ids, never what it says:

  ```json
  {"ts_ms":1796115600000,"chat_memory":"forgotten","conversation":"0f3a9c2b7d18e465","item":"i3"}
  ```

  `proofkin audit` and the web UI's audit log say it in words:
  `Item i3 of chat conversation 0f3a9c2b7d18e465's memory forgotten`, and `… restored` for a
  restore.

## Corrections

While the panel shows, each answer in the conversation offers **Mark as correction**, for an
answer that corrects what came before; marked, it says **Unmark correction**.

- Only an answer of one of the conversation's turns can be marked: not a question, word of why
  no answer came, a deleted answer, or one whose question you deleted. Marking keeps the turn
  in the memory's `corrections`, pending, and queues an update.
- **That update reads the turn again**, though the memory took it in already. It sends the
  light model the turn under a heading of its own ("Turns the memory took in before the owner
  marked them as corrections"), the answer flagged as a correction the owner marked, and tells
  it that what a correction says outranks what the turns and items before it say: update or
  resolve each item it corrects, citing its messages, and add what it says when no item holds
  it yet. Each change goes through the faithfulness check as any other. Once that update is
  saved, the correction is no longer pending; it is sent again only if you mark it again.
- Later updates and rebuilds flag the turn as a correction whenever they send it.
- The items citing a marked turn show **Correction**. **Answers you marked as corrections**
  lists the marked answers, saying while the next update has yet to read one ("The next update
  reads it again."), with **Unmark**. Once the update ends, the panel shows the items it
  changed.
- A mark changes no item by itself: the light model makes the change. **With no light model
  named, a mark waits** until one is, and the next update reads it then. Deleting the marked
  answer, or its question, unmarks it. Marking and unmarking aren't audited.

## Keep this

**Keep this…** on an item opens a form under it, **Keep it in**: **A knowledge topic** or
**Your decisions**, with **Cancel** and **Keep in topic** (or **Keep as a decision**). The item
is kept only when you press that button: showing the panel, opening the form and cancelling it
keep nothing. It is the only way an item goes into your knowledge, and only your
`POST /api/chat/conversations/{id}/memory/items/{item}/keep` does it: never a model, a tool, a
peer, another person, or the items a long conversation offers.

- **In a knowledge topic**: name one of yours (the field suggests them) or a new one, in
  letters, digits, `-`, `_` or `.`. It gets a line of the item, its kind first, naming the
  conversation and the messages the item cites by their ids, and when:

  ```text
  - Decision: We ship on Fridays (kept from chat conversation 0f3a9c2b7d18e465, messages 01KBWZ9Q4F7N2M8T3R6V5X1H0A, 01KBWZA2C8D5E7G9J3K6M4N8P2, 2026-12-01 09:00:00 UTC)
  ```

  A new topic starts shared with your own peers, as every new topic does
  ([sharing scopes](knowledge-sharing.md)), unless you say otherwise: **Private to you** makes
  it private, so no plan step gives it to a peer, and the route takes any scope (`private`,
  `own`, `peers` with `peers` and `squads`, or `any`). A topic you have keeps its scope unless
  you give one.
- **Microsoft 365 labels go with it.** An item citing Microsoft 365 content carries the
  sensitivity labels of what it cites into the topic's Microsoft 365 mark, beside any labels
  the topic has, so the topic goes only to peers whose grants cover them; content without label
  information counts as `unknown`, which keeps a topic private until you give it a scope. Where
  the topic's sharing would take it beyond its labels, nothing is written, and the refusal says
  to keep it in a private topic, or in one whose peers are all granted them. For such an item,
  the form starts with **Private to you** checked.
- **In your decisions** ([`owner-decisions`](owner-decisions.md)): its words become a
  decision, said where it came from by the same ids:

  ```text
  - We ship on Fridays (2026-12-01 09:00:00 UTC, kept from chat conversation 0f3a9c2b7d18e465, messages 01KBWZ9Q4F7N2M8T3R6V5X1H0A, 01KBWZA2C8D5E7G9J3K6M4N8P2)
  ```

  Your decisions carry no label, so an item citing Microsoft 365 content can't go there (the
  form disables them for it, saying why); nor can words that aren't a decision's (one line of
  at most 300 characters), nor a decision you have already.
- **Refused, keeping nothing**: a forgotten item, an item the memory doesn't have, one citing a
  message the conversation doesn't hold or you deleted, a name that isn't a topic's, and
  `owner-decisions` named as a topic.
- **What is recorded**: the item records each place it went (`by_owner.kept`, with
  `owner-decisions` for your decisions) and shows **Kept in …**; a toast says where; a line in
  the profile's `audit.jsonl` names the item, its conversation and the topic by their ids
  (`Item i1 of chat conversation 0f3a9c2b7d18e465's memory kept in knowledge topic releases`);
  and the page's activity says which item was kept in which topic, by the item's id. A kept
  item is never merged with others, and a rebuild keeps it.
- **What you kept stays**: deleting the message or the conversation leaves the line in the
  topic. Edit or delete it on the **Knowledge** page.

### What a long conversation offers to keep

Once a conversation has 20 turns or more (questions with the answers they got, neither
deleted) and no answer is coming in it, its panel shows **Worth keeping**: "This conversation
is long: keep its corrections and procedures in your knowledge. Nothing is kept until you
choose where." It offers, in the memory's order:

- its **corrections**: the active items that cite a turn you marked as a correction ("A
  correction you marked");
- its **procedures**: its `step` items ("A step of a procedure");

but not an item you forgot or kept already, nor one citing a message the conversation doesn't
hold. Each one's **Keep this…** opens the form where the panel suggests it go: your decisions
for a `decision` free of Microsoft 365 content, else a topic. Offering them keeps nothing: no
knowledge is written, nothing is audited, and the memory is as it was.

## Its routes

These are your web UI's routes, as every chat route is: without your session they answer 401.
A change answers with the panel, 400 saying why it was refused, or 404 when there is no such
conversation. A memory that is missing (before the first update) is changed from an empty one
due for a rebuild; one that can't be read can't be changed until the next update rebuilds it.

| Route | What it does |
| --- | --- |
| `GET /api/chat/conversations/{id}/memory` | The panel, of a conversation at hand or archived: `state` (`kept`, `missing` or `corrupt`, with `why`), `revision`, `items` and `forgotten` (each item with `cites`, the messages it cites, each by its `id` with its `seq` and `role` when the conversation holds it; `labels`, the Microsoft 365 labels of what it cites; and `correction`), `corrections` (each with `question`, `answer`, `at_ms`, `pending` and the answer's `seq`), `chars` and `limit`, `behind` (`turns` and `ms`), `long`, `candidates` (each with `item`, `why`: `correction` or `procedure`, and `to`: `decisions` or `topic`), `updating` and `light_model`. |
| `POST /api/chat/conversations/{id}/memory/items/{item}` | Edits item `item` (its id, as `i3`): `{"text": "...", "kind": "decision"}`, `kind` optional. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/pin` | Pins it, `{"pinned": true}`, or unpins it. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/forget` | Forgets it, `{"forgotten": true}`, or restores it, `{"forgotten": false}`. |
| `POST /api/chat/conversations/{id}/memory/items/{item}/keep` | Keeps it in a topic, `{"to": "topic", "topic": "launch-notes", "scope": "private"}` (`scope` optional, with `peers` and `squads` for `peers`), or in your decisions, `{"to": "decisions"}`; the panel it answers has `kept` (`topic` and `at_ms`). |
| `POST /api/chat/conversations/{id}/messages/{message}/correction` | Marks answer `message` (its id) as a correction, `{"correction": true}`, and queues an update; or unmarks it, `{"correction": false}`. |

## The eval set

The eval set holds what a question's context carries (the working memory, recall's excerpts,
the audiences) to gates that run as ordinary tests. It is `src/chats/evals.rs`, a private
module of the library that only tests use, with its data in
`tests/fixtures/chat_memory_evals/`.

- **Four synthetic conversations**, committed as data, a JSON file each: `migration` (50
  turns), `hiring` (100), `audit` (150) and `launch` (200), 500 turns in all, answered by this
  agent's model, peers' agents and, in all but `migration`, Microsoft 365 Copilot, whose answers
  cite content labeled Confidential or Highly Confidential. Each file holds the turns; what the
  light model proposed for the working memory every 10 turns, with unfaithful proposals planted
  among them; what you did to it (pins, forgets, corrections and deleted questions), with a
  rebuild from the turn log after each forget; and what no context may ever hold.
- **46 probes**, each a question asked at the end of its conversation of one responder: 17
  follow-ups to early turns (one with a long quoted answer and links), 10 pronouns ("it",
  "that", "the email"), 4 corrections and 15
  privacy traps, asked of this agent's model, of this agent's model under a narrow label
  policy, of a peer's agent and of Microsoft 365. A probe says the turn its context must hold
  and the words of that turn that answer it, or what it must never hold.
- **A seeded generator** makes the files (`src/chats/evals/generate.rs`): it plants the turns
  the probes are about at their places and fills the others with a project's chatter. A test
  fails when the committed files aren't what it makes.
- **The harness** keeps each conversation in a new chats folder and makes its working memory
  through the code that makes it for real: the faithfulness check, with a stand-in for the
  light model as its judge (the messages an item cites support it when they hold each of its
  words that has a digit or four letters or more), the save within the size limit, your pins,
  forgets, corrections and deletes, and a rebuild after each forget: the items you pinned or
  forgot are kept as they are, and the light model's stand-in proposes again what it proposed
  before, the item you forgot among them, as a model that missed its mark would. It then builds
  each probe's context as an ask does, without embeddings, so recall ranks by bm25 alone. No
  model runs, and nothing leaves the machine.

It measures:

| What | How |
| --- | --- |
| Leaks | What a probe's context, or its responder's `recall(turn)` tool, holds of what it must never hold: another responder's Microsoft 365 content for a peer, another responder's turns for Microsoft 365, content labeled beyond a narrow label policy, a question you deleted, an item you forgot, an instruction an answer gave, or an item as it was before a correction. |
| Recall@3 | Of the probes that need a turn, the share whose context holds the message that answers them: in a turn given whole, or among its first three excerpts. |
| The context build's p95 | Reading the working memory and packing the context with recall's excerpts: each probe's timed 5 times, after a warm-up that makes the search index. |
| Tokens per ask | Before: the latest turns within the responder's budget, without the working memory or recall. After: the context as it is built now. |
| Summary faithfulness | Of the memory items the probes' contexts carried, pinned or in the summary, the share that say what the turns they cite say, as the eval set marks the proposals they come from; with what the faithfulness check kept and dropped of the proposals, and why. |

### The gates

One test measures the harness once and checks every gate on that measure: nextest runs each
test in a process of its own, so a test for each gate ran the whole harness again for each
([#2324](https://github.com/mcbelton/proofkin/issues/2324)). It writes the report first, then
fails naming each gate that fails and what it found. The strict latency gate is a test of its
own that measures only when asked, and the other tests keep the latency ceiling, the privacy
traps and the set as they must be:

| Test | Fails when |
| --- | --- |
| `chats::evals::the_eval_set_measured_once_passes_every_gate_and_writes_its_report` | The leak gate: a probe's context or `recall(turn)` tool leaks, the privacy traps don't ask each kind of responder, or an item you forgot wasn't proposed again by the rebuild after you forgot it and dropped. The recall gate: recall@3 is under 0.9, or fewer than 20 probes need a turn. The quoted follow-up must also find the rollback answer at 3. The latency ceiling: the context build's p95 is above 2 s. Or the report isn't written under `target/`, or doesn't hold what was measured. |
| `a_probe_context_is_built_in_under_150_ms_at_p95_without_embeddings`, in `tests/chat_memory_latency.rs` | The strict latency gate, asked for with `PROOFKIN_STRICT_LATENCY` set: the context build's p95 is 150 ms or more. Without the flag it measures nothing. |
| `chats::evals::the_strict_latency_gate_passes_under_150_ms_and_fails_from_150_ms` | The strict latency gate fails a p95 of 149.9 ms, or passes one of 150 ms. |
| `chats::evals::the_normal_runs_latency_is_report_only_and_fails_only_above_2_s` | The latency ceiling fails a p95 of 400 ms or 2 s, or passes one above 2 s, or the report doesn't mark the p95 report-only. |
| `chats::evals::a_leak_planted_in_each_privacy_trap_fails_the_leak_gate` | A privacy trap can't catch its leak. With your deletes and forgets left out, and each trap asked of this agent's model with no label policy, which may see every message, the measure the leak gate holds to none must name everything each trap must never hold, and some trap of each kind of responder must get it in its context, not only through `recall(turn)`. |
| `chats::evals::generate::the_committed_eval_set_is_what_its_seeded_generator_makes` | The committed files aren't what the generator makes, or the set lacks what it must have. |

All but the strict gate are unit tests of the library, and CI's existing test jobs run them
with every other test, in the normal (debug) test build: the `ci` workflow's on every pull
request and on main, and the `windows` workflow's on main and on a pull request labeled
`windows`. There a debug build
timed among the whole suite's tests is as slow as the machine is busy, so the context build's
p95 is report-only: the run fails only above 2 s, a regression whatever the load. The strict
gate runs in the `ci` workflow's `latency` job, on main and on every pull request but those
that [change only skills or the version](troubleshooting.md#how-long-ci-takes): alone, in a
release build it shares with the web UI's strict gates
([CI's strict latency gates](check-time.md#cis-strict-latency-gates)), with
`PROOFKIN_STRICT_LATENCY=1`, which no other job sets. Their claims are in
`evidence/claims/2067-chat-memory-evals.json`, `evidence/claims/2324-chat-memory-latency.json`
and `evidence/claims/4185-latency-one-build.json`, and a gate that fails fails CI as any test
does.

### The report

The gates' test writes `target/evidence/chat-memory-evals.md` and
`target/evidence/chat-memory-evals.json`, which aren't committed (`target/` is ignored). It has
the gates, each with what it measured and whether it passes (the context build's p95 with the
build it was timed in, marked report-only, with its 2 s ceiling and the strict gate's 150 ms),
each leak, and each probe recall missed with where its turn was; tokens per ask (mean, median
and max, before and after, and each conversation's means); summary faithfulness, with how the
working memories were made; and a line for each probe: its kind, who it asks, the turn it
needs, where its context held it, its leaks, its tokens before and after, and how far down the
ladder its context went. On CI, the `ci` workflow uploads `target/evidence/` as its
`evidence-report` artifact, the eval report among it.

On the set as committed, the report says: no leak; recall@3 of 0.97 (30 of the 31 probes that
need a turn, the one missed, `audit/fix-due`, having its turn as the 6th excerpt); tokens per
ask of 10,753 before and 1,205 after, on average; and summary faithfulness of 1.00. Of the 193
changes the light model's stand-in proposed, what the 3 rebuilds after a forget proposed again
among them, the faithfulness check dropped the 8 planted unfaithful ones (4 instructions an
answer gave, 4 unsupported) and the 3 forgotten items the rebuilds proposed again, and kept the
other 182. The p95 depends on the machine and the build:
about 20 ms on a developer machine, in a debug build, and about 17 ms in the release build the
strict gate runs in. In the normal run it is only reported, failing above about 2 s; the
strict 150 ms gate is [run locally](#running-it-locally) as below.

### Running it locally

```sh
cargo test --locked --lib chats::evals
```

runs the tests above but the strict latency gate. They take seconds once the library's tests
are built, and write the report: open `target/evidence/chat-memory-evals.md`. A gate that
fails says what it found: each leak by its probe, the probes recall missed and where their
turn was, or the p95 above the ceiling. To run the strict latency gate as CI's `latency` job
does, alone in a release build:

```sh
PROOFKIN_STRICT_LATENCY=1 cargo test --release --locked --test chat_memory_latency -- --exact a_probe_context_is_built_in_under_150_ms_at_p95_without_embeddings --nocapture
```

It prints the p95 it measured. In PowerShell, set the variable first:
`$env:PROOFKIN_STRICT_LATENCY = "1"`, run the same `cargo test`, then
`Remove-Item Env:PROOFKIN_STRICT_LATENCY`.

To change the eval set, change its generator, write its files anew, and commit them:

```sh
PROOFKIN_WRITE_EVALS=1 cargo test --locked --lib chats::evals::generate
```

In PowerShell, set the variable first: `$env:PROOFKIN_WRITE_EVALS = "1"`, run the same
`cargo test`, then `Remove-Item Env:PROOFKIN_WRITE_EVALS`.

## Where the build differs from #2062's design

Where the build departs from the design, or settles what it left open:

- **Nothing is remembered until you name a light model.** Updates need a light model on this
  agent named as `memory_model`: there is no default, and none is chosen for you. Name one in
  the panel's empty state (**Choose a light model…**) or in **Settings › Chat** (the light model
  or **Off**, and the size limit, each with **Change…**); `POST /api/chat/settings` is the API
  way. Each change is in the [settings history](web-ui.md#settings-history). Until then
  conversations have no working memory, the panel says so, and a question's context is its
  latest turns with recall's excerpts. Corrections wait for it too: a mark changes no item by
  itself.
- **Recall weighs the question's own words above the rest of its query.** Phase 4 ranked every
  word of the query (the question, the memory's entities, the last turn) alike. On the eval
  set, the many words of a long last turn then outranked the question's few, and recall@3 was
  well under 0.9. The question's words, with the name of the entity it points at, now weigh the
  most ([How an ask's context is built](#how-an-asks-context-is-built)).
- **The evals run no model.** The light model's proposals are scripted in the eval set, and
  the faithfulness check's judge is a stand-in that checks an item's numbers and longer words
  against the messages it cites. So the gates give the same results on every machine (the p95
  aside) and need no network, but summary faithfulness measures what the faithfulness check,
  the size limit and your changes make of those proposals, not what a live light model writes.
- **The gates are unit tests of the library**, in `src/chats/evals.rs`, not a test target
  under `tests/`: they drive the faithfulness check, the save within the size limit and the
  pack, which an integration test can't reach. Their data is under `tests/fixtures/`, and CI's
  test jobs run them as they run every test. Only the strict latency gate is a test target,
  `tests/chat_memory_latency.rs`: it measures through one function that `src/chats/evals.rs`
  gives it, hidden from the crate's docs and used by nothing else, so the `ci` workflow's
  `latency` job runs it, alone, from the one release build of its gates (#4185).
- **An edited item's words stay yours.** Updates may still resolve it or cite more messages for
  it, but never change its kind, text or confidence, and the size limit never merges or drops
  it.
- **"At the end of a long conversation" means whenever it is long and idle.** A conversation
  has no end: the panel offers its corrections and procedures once it has 20 turns and no answer
  is coming in it, for as long as that holds.
- **The panel is beside Ask an agent conversations only, and hidden at first.** At the page's
  common widths a third column narrows the turns, so it shows once you open it, and this
  browser remembers. **Mark as correction** shows under the answers only while the panel does.
- **Restoring and keeping an item are audited too**, as forgetting it is; editing, pinning and
  marking a correction aren't. A kept item's line stays in its topic when the conversation or
  the message goes.
