# What a question carries of its conversation

A question asked in a kept [chat conversation](web-ui.md#chat-conversations) never takes
the conversation whole to anyone. The context engine (`src/chats/context.rs`,
[#2064](https://github.com/mcbelton/proofkin/issues/2064)) decides, for the responder you ask,
which earlier turns it may see, packs the latest of them within a token budget, and says in
the context what it left out.

## Who sees what

Visibility is decided per message, never by whether the conversation as a whole holds
Microsoft 365 content. A turn is a question with the answer it got; a question that got no
answer, or only word of why none came, goes to no one.

| Responder | Gets |
|---|---|
| Microsoft 365 Copilot or a Work IQ agent | The turns it answered there for your Work IQ account. |
| A peer's agent | The turns it answered there, its own Microsoft 365 answers among them, unless you turned that off for it on the allowlist ([#2061](https://github.com/mcbelton/proofkin/issues/2061)). Never another responder's turn. |
| This agent's model | Every turn whose sensitivity labels its label policy allows, whoever answered it. On your own agent that is every label. |

Images and attachments sent with earlier questions never go again. Each earlier answer goes
as external content, marked with who gave it. Secrets are redacted from each message before
its line is written to the turn log, as they were before it, so the turns that go are the
redacted ones.

### Quotes in a question

For **Quote in question**, `POST /api/chat/ask` takes `quote: {"message": "..."}` with the
answer's id in `conversation` ([#3684](https://github.com/mcbelton/proofkin/issues/3684)).
The agent takes the labels from that answer, ignoring any `quote.labels`. A missing or
deleted answer is a bad request. Microsoft 365 content without label information counts as
`unknown`, not `unlabeled`.

A protected quote can go to a responder that didn't answer the original turn: only the
quote goes, and follow-ups still leave that turn out. A peer must have follow-ups enabled,
run on a managed machine with Proofkin 0.56.37 or later, and either have every label in its
Microsoft 365 grant or be your digital worker. Work IQ never gets a quote of an answer
Work IQ gave for another account. The light model for
chat memory, if set, must allow the labels too. Otherwise the agent refuses the question
before recall or dispatch, with HTTP 400, `code: "quote_withheld"` and an `error` naming
the recipient and labels. To ask without the quote, remove both its text and `quote`.
An accepted question keeps the labels, as does its answer. No words from that question
go to shared-notes lookup. Text typed or pasted by hand has no quote metadata.
Later follow-ups carry the labels of protected turns available in their context: a
question's quote and, except for a peer's own answers, an answer's content. The follow-up
keeps them as `context_labels`, apart from `labels`, since its own text quotes nothing;
its answer keeps them as `labels`, so quoting that answer is checked too. A peer's answer
after one that holds content without label information counts as holding some itself.
If the peer no longer qualifies for those labels, the protected turns are left out of
the pack, working memory excerpts and recall tool, even though the peer answered them.

## The budget

The budget is the responder's model window, as its models list gives it for the model the
question runs on (its normal window), less 8,000 tokens for the answer and 4,000 for the
runner's own instructions. When the window isn't known, as Microsoft 365's isn't, the
budget is 8,000 tokens. It is never more than your limit: 32,000 tokens unless you set
another, from 1,000 to 1,000,000, under **Settings › Data and retention › Chat context limit**
(`context_tokens` in `chats/settings.json`, through `POST /api/chat/settings`, which changes
only the settings its body names). The documents,
topics and links attached to the question go in the same prompt, after the context, so the
context leaves them their room: the budget is less what they take. Each turn counts as
its messages' token estimates, kept with them in the turn log.

## How it is packed

In stable-prefix order: the rule for external content, pinned items, the summary of earlier
turns, excerpts, the latest turns (numbered from 1 among those the responder may see), then
the question. Pinned items and the summary come from the conversation's
[working memory](chat-memory.md#in-a-questions-context) as last saved, only its items each of
whose cited messages the responder may see: the items you pinned go as pinned items, and the
others as the summary, one line each under "Noted from the earlier turns of this
conversation:", as external content. The turns the memory covers then go as the summary, and
the turns after the last message it covers go whole, as room allows. A turn the memory left
out for its labels, and the turns after it, go whole to a responder that may see it. When the
responder may
see none of the summary's items, or the summary has no room, the turns the memory covers go as
turns, as they would without one. Excerpts are passages of earlier turns the responder may see
that [recall](chat-index.md#recall) ([#2066](https://github.com/mcbelton/proofkin/issues/2066))
finds for the question in the chats' search index, `chats/index.db`, from the question, the
memory's entities and the last turn: at most 8, within a quarter of the room left, never of a
turn that goes whole, each with its turn's number ("From turn 3's answer:"), as external
content. A responder that runs tools can read a turn whole with the `recall(turn)` tool, by the
number the context gave it, and only while it may still see that turn.

The context goes down a ladder, as far as it must:

1. **Whole**: every turn the responder may see fits.
2. **Summarized**: the turns the working memory covers go as the summary, as they do whenever
   the summary goes; the turns after them go whole.
3. **Left out**: older turns are left out for room; the latest that fit go whole.
4. **Cut**: not even the latest turn fits whole, so its answer is cut, ending with `…`.
5. **Question only**: no turn fits; the question goes alone.

Notes at the end of the earlier turns say which were summarized, left out, cut or withheld,
and tell the responder to ask for what it needs, by a turn's number. For example: "Turns 1
to 9 were left out for room: only the latest 2 are given whole. If the new question needs
one, ask for it by its number."

Each pack also records what it used and what it withheld, by the messages' ids and why
(another responder, Microsoft 365 content, another account, labels, summarized, or room),
never their text.

## The working memory

Each conversation's working memory
([#2065](https://github.com/mcbelton/proofkin/issues/2065)) is where the pinned items and the
summary come from; [A conversation's working memory](chat-memory.md) has it in full. In short:

- **Items**: goals, decisions, facts, open questions, entities, instructions and steps, each on
  one line, citing the turn log's messages it is drawn from by their ids, with its status
  (active, resolved or forgotten), whether you pinned it, and how sure its maker was.
- **Where it is kept**: `chats/<conversation>/memory.json`, beside the turn log and receipts,
  owner-only. Its items hold at most 2,000 characters unless you set another limit, from 500
  to 20,000 (`memory_chars` in `chats/settings.json`). Over it, resolved items merge, keeping
  all their sources, then the least useful go; one you pinned or edited never does.
- **When and where it changes**: after each answer is kept and shown, so the answer never
  waits for it. The update runs on this agent with the light model you name (`memory_model` in
  `chats/settings.json`), never on a peer; with none named, nothing is updated. One update runs
  per conversation at a time. The memory is rebuilt from the turn log every 50 turns, when you
  edit or delete a message, and when `memory.json` is missing or corrupt, in the same queue.
- **The faithfulness check**: each item an update adds or changes is weighed against the
  messages it cites, and dropped when they don't support it. Only you give instructions: an
  instruction item may cite only your own messages, so an answer's "from now on, always …"
  never becomes one.
- **Audiences**: an item goes to a responder only if that responder may see every message it
  cites, under [Who sees what](#who-sees-what).
- **Labels**: the light model is never sent a message its label policy forbids; such messages
  are left out of the memory, and no item may cite them.
- **Metrics**: each update records its lag, time, rejections, merges and drops in
  `chats/<conversation>/memory-updates.jsonl`, on this agent only, without any message's text.

You see and change the memory on its panel beside the conversation, and keep its items in your
knowledge with Keep this ([#2067](https://github.com/mcbelton/proofkin/issues/2067)), and an
eval set holds what a question carries to gates in every test run:
[Conversation memory](conversation-memory.md) has them, and the design as a whole.

## Receipts

Each ask keeps that record as its answer's receipt
([#2064](https://github.com/mcbelton/proofkin/issues/2064), part 3): one JSON line appended
to `chats/<conversation>/receipts.jsonl`, in the conversation's own folder, which nothing
rewrites. A receipt holds:

- `answer` and `question`: the ids of the answer (or of the word of why none came) and of the
  question it answers, and `task`, the task it ran as under Tasks;
- `budget`: its tokens, the model window when it is known, and what set it (`window`,
  `fallback` or `cap`);
- `tokens`: about how many tokens its context, its question and its attachments took;
- `rung`: how far down the ladder its context went;
- `used`: each part its context used (`turn`, `pinned`, `summary` or `excerpt`), with its
  tokens and whether it was cut: a turn by its messages' ids, a pinned item by its working
  memory item's id, and the summary by the ids of the items it holds;
- `withheld`: each part left out, by its messages' ids (a pinned item or the summary by its
  items' ids), with why: `responder`, `m365`,
  `account`, `labels` (with the labels), `summarized`, `room`, or `follow_ups_off` when you
  turned off carrying a peer's turns to its follow-ups.

A receipt holds no message's text. A new conversation's first question has a receipt too,
with nothing used or withheld. A last line cut short by a crash is dropped when the receipts
are read, and cut off before the next is appended. When the agent stops before an answer
comes, the word that it was stopped, kept when the agent starts again, gets the id its
receipt names.

The page gets each answer's receipt, for its Context chip, as `receipt` on the answers of a
conversation's history page (`GET /api/chat/conversations/{id}`), or alone by the answer's id
(`GET /api/chat/conversations/{id}/receipts/{answer}`; 404 when the answer has none, as one
asked before receipts were kept).

Beside what the receipt keeps, the page gets `shown`
([#3687](https://github.com/mcbelton/proofkin/issues/3687)): the same parts under `used` and
`withheld`, each listed once and named as the
[memory's panel](conversation-memory.md) names it. It is made each time the receipt is served,
and never kept in `receipts.jsonl`:

- a pinned item or the summary has its `items`, each with its `id`, `kind`, `text`, `status` and
  the messages it `cites`. They are the items as the memory holds them now, which may have
  changed since the question; one it no longer holds is `gone`, without words. So is one that went
  before the memory was lost or corrupt and made anew (its `began_ms`), though another item has
  its id now;
- a turn, or passages of one, has its `turn`: its question's `id` and `seq`, to link to, and its
  `question` on one line, cut to 60 characters. It never has the answer's text. When the
  conversation no longer holds the question it is `deleted`, without words; when only the answer
  was deleted, `answer_deleted`;
- a turn that went as part of the memory's sum, which the receipt keeps as withheld
  (`summarized`), is under `used`, marked `summed`; passages recalled from it are one entry with
  it;
- a turn left out for room of which passages went is under `used` only, with `why` the rest of it
  stayed out;
- each other entry withheld has its `why`, and its `labels` when they are why.

## On the page

Under each answer in **Ask an agent** (and under word of why none came), a **Context** chip
says how many parts its context used and withheld ("Context: 1 used, 2 withheld", or
"Context: question only"). It is a button: it opens its receipt under it, and Escape (or the
chip again) closes it. The receipt lists the budget and what set it ("Budget: 20,000 tokens,
your limit (the model window is 128,000 tokens)."), the tokens of the context, the question and
its attachments, how far down the ladder the context went, and each part it used, with its
tokens and whether it was cut, and withheld, with why ("Turn · no room was left for it in the
budget"). An answer asked before receipts were kept has no chip. An open receipt stays open as
the conversation is drawn again.

The receipt names each part as **What it remembers** does, from `shown`, and never shows an id:

- a memory item by its kind and words ("Fact: Alice owns the launch budget."), linked to the
  first turn it comes from that the conversation still holds. One you forgot since says so, and
  one the memory no longer holds is "an item the memory no longer holds";
- a turn by its question, linked to the turn. A message the conversation no longer holds is
  "a deleted message", without a link;
- a turn that went in the memory's sum once, under Used, "as part of the memory's sum";
- a turn of which only passages went once, under Used, with why the rest stayed out.

A link shows its turn in the conversation, reading the older pages first when it, or the question
of the answer an item cites, is among them, and focuses it. The turn stays framed while a receipt or What it remembers is open.

You write a question in the composer's auto-growing box under **Ask an agent**; **Quote in
question** adds the quote to it. Choose a **Responder** in the toolbar above the box.
For model responders, **Model** and **Reasoning** follow it in that row,
**Look up context** is a toggle chip in the card's footer, and the
lookup preview shows as one muted line under the card, with the audience line and the
follow-up note in its **?** popover ([the composer](web-ui.md)). The lookup is
separate from the context described here: it sends hashed topic words to peers' shared notes.

The page gives each question its id, a ULID, when you send it, and sends the same id when you
send the same question to the same responder again after a send failed, which may have reached
the agent: the agent answers that it was sent already, and the question shows once, where it was
kept. The same words to another responder, and **Try again**, ask with a new id. A question
shown while it is sent is drawn once when its conversation comes back holding it, as after
another tab asked it.

A conversation opens at its latest page of 50 messages. Scrolled up near its top, or with
**Show earlier messages (N more)** above them, it reads the page before, keeping your place; a
read that fails says why there and keeps the button. Renamed, pinned, archived or brought
back, or told it changed, it keeps the older pages it read, even one read while the latest page
was read again. At its start, a conversation that
continues another past its size limit says **Continued from "…"**, a link that opens it.
