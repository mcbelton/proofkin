# What a question carries of its conversation

A question asked in a kept [chat conversation](../README.md#chat-conversations) never takes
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
the question. The summary and excerpts have their places but are empty for now.

When the context is full it goes down a ladder:

1. **Whole**: every turn the responder may see fits.
2. **Summarized**: the older turns a summary covers go as the summary.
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
- `used`: each part its context used (`turn`, `pinned`, `summary` or `excerpt`), by its
  messages' ids, with its tokens and whether it was cut;
- `withheld`: each part left out, by its messages' ids, with why: `responder`, `m365`,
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

## On the page

Under each answer in **Ask an agent** (and under word of why none came), a **Context** chip
says how many parts its context used and withheld ("Context: 1 used, 2 withheld", or
"Context: question only"). It is a button: it opens its receipt under it, and Escape (or the
chip again) closes it. The receipt lists the budget and what set it ("Budget: 20,000 tokens,
your limit (the model window is 128,000 tokens)."), the tokens of the context, the question and
its attachments, how far down the ladder the context went, and each part it used, with its
tokens and whether it was cut, and withheld, with why ("Turn · no room was left for it"), by its
messages' ids. Where the page has read the question a turn starts with, it names it too. An
answer asked before receipts were kept has no chip. An open receipt stays open as the
conversation is drawn again.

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
