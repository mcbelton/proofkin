# A conversation's working memory

Phase 3 of the chat memory ([#2065](https://github.com/mcbelton/proofkin/issues/2065), from
[#2062](https://github.com/mcbelton/proofkin/issues/2062)) gives each kept
[chat conversation](web-ui.md#chat-conversations) a working memory: short, typed items drawn
from its turn log, each naming the messages it comes from. The module is
`src/chats/memory.rs`. It keeps the memory, checks what goes in it, goes in each question's
context filtered for its responder, and is updated after each answer by a light model on this
agent that you name (see [How it is updated](#how-it-is-updated)). Phase 5
([#2067](https://github.com/mcbelton/proofkin/issues/2067)) shows it on a panel beside its
conversation, where you edit, pin, forget and restore its items and mark answers as
corrections, and keeps its items in your knowledge with Keep this:
[Conversation memory](conversation-memory.md) has those, and the design as a whole.

## What it holds

The memory is `chats/<conversation>/memory.json`, in the conversation's own folder beside its
turn log and receipts, owner-only, written whole and atomically on each save. It holds:

- `revision`: raised by each save; 0 before the first;
- `covers`: the last message of the turn log it covers, by its `id` and `seq`: the messages
  after it aren't in it yet;
- `added`: how many items were ever added, so each new item gets a new id (`i1`, `i2`, …);
- `items`, each with:
  - `kind`: `goal`, `decision`, `fact`, `open_question`, `entity`, `instruction` or `step`;
  - `text`: on one line, secrets redacted, at most 500 characters;
  - `sources`: the ids of the turn log's messages it is drawn from, at least one;
  - `revision`: the memory's revision that last changed it;
  - `status`: `active`, `resolved` or `forgotten`;
  - `pinned`: whether you pinned it;
  - `confidence`: how sure its maker was, from 0 to 1;
  - `by_owner`, once you changed it on
    [the panel](conversation-memory.md#the-panel-what-this-conversation-remembers): when you
    edited it (`edited_ms`), when you forgot it and its status before (`forgot`: `at_ms` and
    `was`), and each place you kept it (`kept`: `topic` and `at_ms`);
- `left_out`: the messages left out of it, each by its `id`, with why (`"why": "labels"` and the
  `labels` the light model's label policy forbids; see [Labels](#labels));
- `rebuilt`: the place (`seq`) of the last message its last [rebuild](#rebuilds) covered;
- `due`: `edited` or `deleted` while a rebuild is due because you edited or deleted a message;
- `corrections`: the turns you marked as [corrections](conversation-memory.md#corrections),
  each by its `question` and `answer` ids, with when you marked it (`at_ms`) and whether the
  next update has yet to read it again (`pending`);
- `began_ms`: when it was started with no memory to go on from: the first time, or after
  `memory.json` was lost or corrupt. Its items are numbered from `i1` since then, so an id that
  the [receipt](chat-context.md) of a question asked before it names is another item's. A memory
  saved before this was kept has none.

Reading it never fails: a missing file is reported as missing, and one that can't be read or
parsed, or holds what a save never writes (an item without a source, two items with one id, an
id past the count of items added, a confidence out of its range, an item changed at a revision
the memory hasn't reached, one that says when it was forgotten but isn't, a correction naming
no turn, or one turn marked twice), as
corrupt, saying why. A conversation goes on without it either way.

## How it changes

A patch adds items, updates them (their kind, text or confidence; their sources gain those it
cites) or resolves them, and names the memory's revision it was made from and the last message
it covers. It is saved only while the memory is still at that revision, and the save raises it;
otherwise it is out of date, nothing is saved, and it is made again from the memory as it is.
A patch isn't saved over a corrupt memory, which must be rebuilt first. No patch changes a
forgotten item or adds again what it says (see
[the faithfulness check](#the-faithfulness-check)), nor changes the kind, text or confidence of
one you edited.

## The faithfulness check

Before a patch is saved, each item it adds or changes is checked against the messages it cites.
It is dropped when it cites no message, cites a message left out of the memory, cites a message
the turn log doesn't have, names an item it can't change (a forgotten one, one resolved
already, or one you edited, in its kind, text or confidence), would make an instruction cite a
message that isn't yours, or when the messages it cites don't support it. An item that cites a
message left out is dropped before anything is asked about it.
Whether the messages support an item is asked of a model on this agent, never a peer's; an item
that model can't weigh is dropped too. The
check keeps the rest and counts what it dropped, with why. Each change is weighed on the memory
as the changes kept before it in the patch leave it, so what it keeps can be saved whole: an
item resolved twice is dropped the second time.

Only you give instructions. A change that adds an `instruction` item, changes or resolves one,
or makes an item one or one no longer, is dropped, before anything is asked about it, unless
the item, as it is and as it would be, cites only messages of yours: never an answer or a
peer's message. So an answer that says "from now on, always …", in a responder's own words or
in a mail Work IQ quotes, never becomes an instruction that later questions' context carries,
nor lifts one of yours; it can still be kept as a fact. The light model is told so when it is
asked for a patch.

An item you forgot doesn't come back
([#2324](https://github.com/mcbelton/proofkin/issues/2324)). A [rebuild](#rebuilds) sends the
light model the turns again, and so does a [correction](conversation-memory.md#corrections) you
mark, so it could note what a forgotten item says once more. It is shown the items you forgot
that it may see, each marked `forgotten by the owner: don't add again`, and told never to add
again what one says, even when a correction says it. A change that adds an item citing a
message a forgotten item cites is dropped (as `forgotten`) when its words are the forgotten
item's, whatever their case, spacing and punctuation, or when the same model, asked, says it
says what the forgotten item says. That model is asked only about a forgotten item each of
whose messages it may see. An item in the same words drawn only from other messages is kept:
you said it again.

## Its size limit

The memory's items may hold at most 2,000 characters unless you set another limit, from 500 to
20,000 (`memory_chars` in `chats/settings.json`). Set it in **Settings › Chat**, where the
limit shows with **Change…**, or through `POST /api/chat/settings`, which changes only the
settings its body names. An item takes the characters of its line as a
question's context shows it (`Fact, resolved: …`); a forgotten item takes none.

Each save keeps the memory within the limit. When it would go over:

1. the resolved items of each kind that you didn't pin, edit or keep are merged into the first
   of them: its text is theirs joined with `; ` (cut at 500 characters), it cites every message
   any of them cited, and it is as sure as the least sure of them. Since a responder gets an
   item only if it may see every message the item cites, a merged item goes only to the
   responders that could see all its parts;
2. while it is still over, the item worth least goes: a resolved one before an active one, then
   the least sure, then the one changed longest ago.

An item you pinned or edited is never merged nor dropped, and one you kept is never merged.
When the items you pinned or edited are alone over the limit, they are all kept.

## Rebuilds

The memory is made anew from the turn log, instead of updated, by the next update of its
conversation when:

- `memory.json` is missing (as before a conversation's first update) or corrupt;
- 50 turns were answered since its last rebuild;
- you edited or deleted a message (see below).

A rebuild is queued and run as an update is (see [How it is updated](#how-it-is-updated)): on
this agent, off the answer's path, never beside another update or rebuild of the same
conversation, so the chat keeps answering while it runs. It sends the light model the turns from
the first, 20 a prompt, under the same [label rule](#labels), each patch through
[the faithfulness check](#the-faithfulness-check), and keeps the memory within its limit after
each prompt. The rebuild every 50 turns sends only the latest 200 turns the light model may
see, and any before them the memory hadn't taken in yet, so it costs no more as the
conversation grows: the items that cite an earlier turn are kept as they are, without being
weighed again, and are shown to the light model with the turns it sends, so it can update or
resolve them; the others are made anew. A rebuild because `memory.json` is missing or corrupt,
or because you edited or deleted a message, still starts from the first turn. The items you
pinned, edited, forgot or kept are kept as they are while the messages they cite are still
there. Only after you edit a message that one you pinned or kept cites is it weighed again by
the same model, against the message as edited: it is dropped when the message no longer
supports it, and when the model can't weigh it the rebuild fails and is tried again rather than
drop it. One in your own words isn't weighed again. The turns you marked as corrections stay
marked, each flagged as one in the prompt that sends it. The rebuilt memory replaces the old
one only while that is as the rebuild found it; otherwise the rebuild starts again. It is
recorded as an update is, with why it rebuilt.

### Editing and deleting a message

You can edit a question or private message of yours, and delete any message:

- `POST /api/chat/conversations/{id}/messages/{message}` with `{"text": "..."}` edits message
  `message` (its id) to say `text`; an answer can't be edited, nor a message edited to say
  nothing;
- `DELETE /api/chat/conversations/{id}/messages/{message}` deletes it: its text, citations,
  labels, attachments and images go.

Either keeps the message's id and place, so the messages after it keep theirs, and writes the
conversation's turn log whole again (`edited_ms` or `deleted_ms` on the message says when). A
deleted message goes in no question's context again, nor does the turn it was part of, and
search no longer finds it. A delete drops each memory item that cites the message at once,
whatever you did to it, and unmarks its turn if you marked it as a correction, so no context
holds one even before the rebuild. Both mark the memory `due` for a rebuild, which the next
update makes; it is queued at once when a light model is named. When there is no
`memory.json` yet, or it is corrupt, an empty one marked `due` is written, so a rebuild
already running from the message as it was is made again instead of saved.

## Who gets which items

Each responder gets only the items it may see. An item goes to a responder only if that
responder may see every message the item cites, under the
[per-message audiences of a question's context](chat-context.md): a peer's agent only the
turns it answered, Work IQ only the turns it answered for the same account, and this agent's
model the turns its label policy allows. A message the turn log no longer has is visible to no
one, so an item that cites one goes to no one. A forgotten item goes to no one. So a peer never
gets an item drawn from another responder's Microsoft 365 turn, while that responder does.

## In a question's context

When a question is asked in a conversation, its context takes the memory as last saved,
filtered for the responder, within the context's token budget:

- the items you pinned go as the context's pinned items;
- the others go in the summary's place, one line each with its kind (`Fact: …`; a resolved one
  `Fact, resolved: …`);
- after them, word for word, come the turns that responder may see after the last message the
  memory covers. While the memory lags behind the conversation, those are the turns it hasn't
  taken in yet. The turns it covers go as it, and the notes say so. A turn the memory left out
  (see [Labels](#labels)) is in none of its items, so a responder that may see it, such as this
  agent's model when its label policy is wider than the light model's, gets that turn and the
  turns after it whole: the summary stands only for the turns before it.

The answer's receipt lists the summary and each pinned item by the ids of the items they hold.
With no memory, or none that responder may see, the context is what it is without one. A memory
that can't be read is left out, and the agent's log says why. A follow-up to a peer whose turns
you turned off carrying gets no items either.

## How it is updated

Once an answer is kept in its conversation and shown, an update of that conversation's memory
is queued, and the answer goes on: it never waits for the update. The update runs on this
agent, never on a peer, with the light model you name in the chat settings (see
[The light model](#the-light-model)); without one, nothing is updated. It sends that model the
memory's items it may see (the items you forgot among them, each marked not to be added again)
and the turns after the last message the memory covers, and gets back a patch that adds,
updates and resolves items. A change to an item the model wasn't shown is
refused. A turn you marked as a [correction](conversation-memory.md#corrections) since the last
save is sent again, flagged as one, though the memory took it in already, and the model is told
to leave the words of an item you edited as they are. The patch goes through
[the faithfulness check](#the-faithfulness-check), asked of the
same model, and is saved only if the memory is still at the revision the update read; otherwise
the update starts again from the new revision, three tries in all.

Only one update runs per conversation at a time. The answers that come while it runs are
handled together in one more pass after it, however many there are.

### Labels

The light model is never sent a message its label policy forbids. A turn whose sensitivity
labels the policy doesn't allow goes neither in the patch it is asked for nor in an item it
weighs. Its question and answer are recorded in the memory's `left_out`, with the labels that
kept them out, and an item that cites one is dropped. That holds when the policy is narrowed
later too: the next update leaves out the messages it now forbids, and drops the items already
drawn from them. Their text stays in the turn log as it was, so local search still finds them,
and the memory covers past them.

### The light model

`memory_model` in `chats/settings.json` names it. There is no default: no light model is chosen
for you, and until you name one nothing is updated. There are two places on the page, and the
API:

- **The panel's empty state.** While none is named, [What it remembers](conversation-memory.md#the-panel-what-this-conversation-remembers)
  offers **Choose a light model…**. It lists this agent's models, a fast, cheap one first (for
  example a Haiku, Luna, Flash or Mini model), and the sensitivity labels it may read, **General**
  and **unlabeled** by default. Choose a model and labels, then **Save model**. The next
  answer's update can fill the panel.
- **Settings › Chat** shows the light model (or **Off**) and the memory's size limit
  (`memory_chars`), each with **Change…**, as for the context limit. **Turn off** stops updates
  without removing items already remembered. A model this agent doesn't have is refused, in the
  agent's words.
- **The API**, `POST /api/chat/settings`:

```json
{"memory_model": {"provider": "copilot", "model": "gpt-5-mini", "labels": ["General", "unlabeled"]}}
```

- `provider`: one of this agent's providers (`copilot`, `claude` or `codex`);
- `model`: a model this agent allows and the provider offers. `GET /api/models` groups
  models by provider under `listed`. For a provider that doesn't list models, use a name
  configured as allowed or as the default. Leave `model` out to use the provider's default;
- `labels`: the sensitivity labels it may get (`unlabeled` for content without a label); left
  out, every label, as this agent's model may get. Microsoft 365 content without label
  information goes only when it is left out.

It runs read-only, as a question only, in an empty folder, for at most two minutes a prompt. No
peer can be named. An update normally asks the light model one short question after each
answer. Checking proposed items and rebuilding memory can cost additional questions.

Turning it off is one click: **Turn off for all chats** in the panel or **Turn off** in
Settings › Chat (through the API,
`{"memory_model": null}`). Updates stop, a memory already saved stays as last saved, and the
panel then says memory is off and why. Each change of `memory_model` or `memory_chars` is
recorded in the [settings history](web-ui.md#settings-history).

### What each update records

Each update writes one line to `chats/<conversation>/memory-updates.jsonl`, beside the memory,
owner-only, kept and deleted with the conversation and never sent to a peer. It holds no
message's text:

- `at_ms`: when it started;
- `lag`: how far the memory was behind when it started: `turns` answered after the last message
  it covered, and `ms` since the first of them was answered;
- `took_ms`: how long the update took;
- `outcome`: `saved`, `up_to_date` (another save covered its turns first) or `failed`, with
  `error`;
- `base` and `revision`: the revision it read and the one it saved; `redone`: how many times it
  started again because the memory moved on;
- `turns` sent to the model (the corrections it sent again among them), and `kept`: the changes
  saved;
- `left_out`: the messages it left out, with why; `dropped`: the ids of the items it dropped
  because they cite one (a rebuild also names here the items you pinned, edited, forgot or kept
  that it couldn't keep because a message they cite was deleted);
- `rejections`: why the faithfulness check rejected each change it rejected: `no_sources`,
  `left_out` or `not_in_log` (with the message's `id`), `no_item` (with the item's `id`),
  `empty`, `not_owners` (an instruction that would cite a message that isn't yours, with its
  `id`), `forgotten` (an item that would say again what an item you forgot says, with that
  item's `id`), `unsupported`, or `unchecked` (with the `error`: why it couldn't be weighed or
  made on the memory), for example `{"why": "unsupported"}`;
- `rebuild`: why it rebuilt the memory, when it did: `missing`, `corrupt`, `turns`, `edited` or
  `deleted`;
- `window`: when a rebuild every 50 turns sent only the latest turns, which: `from` (the first
  it sent, by its number among the turns the light model may see), `of` (how many those are)
  and `older` (how many items it kept as they were because they cite an earlier turn, the items
  you pinned, edited, forgot or kept aside), for example
  `{"from": 1801, "of": 2000, "older": 37}`;
- `merged` (each `into` an item, `from` the items merged into it) and `trimmed` (the ids of the
  items dropped for room): what keeping the [size limit](#its-size-limit) did.

## The later phases

Phase 3 builds the memory, its updates and rebuilds, and its place in a question's context.
The later phases of [#2062](https://github.com/mcbelton/proofkin/issues/2062) build on it:

- **Recall** ([#2066](https://github.com/mcbelton/proofkin/issues/2066), phase 4) fills the
  context's excerpts from [the chats' search index](chat-index.md#recall): the names of the
  memory's active entities the responder may see go in its query, and "that", "it" or "the
  email" in a question mean the most recent of them, whose cited messages' passages go first.
  With a [local embedding model](chat-index.md#embeddings) named, recall also finds passages in
  other words.
- **The panel, Keep this and the evals**
  ([#2067](https://github.com/mcbelton/proofkin/issues/2067), phase 5): the page shows the
  memory's items beside their conversation, where you edit, pin, forget and restore them and
  mark answers as corrections; Keep this keeps an item in your knowledge, only on your click;
  and an eval set holds what a question carries to gates in every test run. See
  [Conversation memory](conversation-memory.md).

The page doesn't offer editing or deleting a message, nor the update records, yet: the routes
above do. The `memory_chars` and `memory_model` settings are on the page, as
[above](#the-light-model).
