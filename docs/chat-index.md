# The chats' search index

Phase 4 of the chat memory ([#2066](https://github.com/mcbelton/proofkin/issues/2066), from
[#2062](https://github.com/mcbelton/proofkin/issues/2062)) keeps one search index of a profile's
[chat conversations](web-ui.md#chat-conversations): `chats/index.db`, a SQLite database with
one FTS5 table, and the chunks' vectors when you name a [local embedding model](#embeddings).
The module is `src/chats/index.rs`. The **Search conversations** box of the Conversations list
reads it, instead of reading every conversation's files, and [recall](#recall) reads it for a
question's context.

## What it holds

The conversations at hand and archived, never the deleted ones. Each message is cut in chunks
of at most 400 tokens, counted as a question's context counts them (a token for each 4
characters), each starting about 50 tokens before the end of the one before, cut between words
where it can be. Each row holds:

- the conversation's id, the message's id and place, and when it was written;
- the turn's number in its conversation, from 1: a question or a private message starts a turn,
  and an answer is in its question's turn. Messages keep their places when you edit or delete
  one, so turns keep their numbers too;
- the chunk's number among its message's chunks, from 0, its text and how many words it has;
- who may see it, as [a question's context decides](chat-context.md): who wrote the message, the
  responder that answered its turn, the Work IQ account it answered for, the sensitivity labels
  of the turn's question and answer, whether the turn holds Microsoft 365 content, and whether
  it is a question with the answer it got, neither deleted (a private message, a question not
  answered yet, or one that got only word of why no answer came, goes to no responder).

Beside the chunks it keeps what the list shows of each conversation (its title, responder,
counts and dates), and the stamp of its files as they were indexed: their sizes and when they
were last written.

## How it follows the turn logs

The turn logs stay the source; the index follows them.

- **Each save of a conversation updates it.** A new message's chunks are added at once, with
  the turn it completes: an answer's turn gets its responder, account and labels.
- **Editing and deleting a message.** When you delete a message, its rows go; when you edit
  one, its rows are replaced with chunks of the new text.
- **Deleting a conversation**, yours or the retention's, removes its rows; bringing it back
  indexes it again; purging it leaves none.
- **An update that fails never fails the save.** It is logged, and the index catches up from
  the turn log: the next **Search conversations** indexes anew each conversation whose files
  changed since it was indexed, by their stamp, reading only those, and forgets those no longer
  kept; the next recall in a conversation does the same for that conversation alone, so a
  message whose update failed is still recalled. Recall also leaves out a passage its message
  no longer says.
- **It is made anew from the turn logs** when `index.db` is missing, won't open, isn't a
  database, fails its integrity check (run the first time the agent opens it), says it is
  corrupt while being read, or has another schema version. A save doesn't make it: the next
  search or recall does, so a profile that never searched nor asked a follow-up has none.
  Deleting `index.db` while the agent is stopped is safe: it is made again from the turn logs.

It holds the messages' text, Microsoft 365 content among it, so it is kept as the turn logs
are: owner-only, as the rest of the `chats` folder (0600 on Unix), on this agent, never sent to
a peer. Secure delete is on in SQLite and in FTS5, so text removed from the index doesn't stay
in its file.

## Searching it

A search quotes each of its terms (split on spaces), so FTS5's syntax in what you type
(`AND`, `OR`, `NOT`, `NEAR(...)`, `column:`, brackets, stars, quotes) is read as words and can
neither break the query nor change what it asks. It searches the chunks' text alone, never the
conversations' ids.

- **Search conversations** finds the conversations whose messages have every word you type, in
  any order, each as the start of a word (`pars` finds "parser"), whatever their case, or whose
  title does. Each says whether its title has them, how many of its messages do, and the latest
  one's words around them, the latest active conversation first
  (`GET /api/chat/search?q=…`).
- The index's own search (`Index::search`) returns the best chunks for any of the terms, by
  FTS5's bm25 over the whole index.
- Recall's search (`Index::recall`) reads one conversation's chunks: FTS5 finds those with any
  of the query's terms among that conversation's alone, and bm25 ranks them with the
  conversation's chunks as the corpus. FTS5's own bm25 counts each term's chunks across the
  whole index, which takes long in a large one.

## Recall

When you ask a follow-up in a conversation, recall (`src/chats/recall.rs`) puts passages of its
earlier turns that bear on the question in the context's excerpts
([how the context is packed](chat-context.md#how-it-is-packed)). A follow-up to a peer whose
turns you turned off carrying gets none, as it gets no earlier turn.

- **The query** is what you typed, the names of the working memory's active entities the
  responder may see, the last turn it may see (question and answer), then lines you quoted
  with `>`. Link text counts, but URLs don't. Words found only in quotes weigh less than
  your own and no more than the last turn's. Only your own text can point at an entity.
  Its words go in once each, without stopwords ("the", "what", "that"…) and one-letter words,
  at most 48 of them, so a long last turn keeps it quick. The question's own words (with the
  name of the entity it points at, below) weigh more than the others: each of those weighs at
  most as much as one of the question's, and all of them together no more than the question's
  do, so a passage with the words you asked isn't outranked by one that shares many words with
  the last turn. The [chat memory's evals](#its-evals) measure what that changes.
- **Deixis**: "that", "it", "this", "those", "these" or "them" in the question mean the most
  recent salient entity: of the active entity items the responder may see, the one whose cited
  messages are the latest. "The email" (or "the mail", "message", "document", "doc", "file",
  "meeting", "thread", "draft", "attachment") means the latest of them whose name has that
  word, else the most recent. Its name goes first in the query, and the passages of the
  messages it cites go first among the excerpts. So "turn that into a reply" after an email
  analysis recalls the email's turn. With no entity the responder may see, nothing is
  pointed at, and the query is the question and the last turn.
- With an [embedding model](#embeddings), the vector is made from what you typed, after the
  name of the entity it points at. Neither quoted lines nor URLs go into that vector.
- **Who sees what**: a passage goes only to a responder that may see its message, as its row in
  the index says and as the turn log says now, under the same rules as the rest of the context
  ([Who sees what](chat-context.md#who-sees-what)). A passage its message no longer says (an
  edit the index hasn't caught up with) is left out.
- **Turn numbers**: a turn is numbered from 1 among the turns that responder may see, as the
  pack numbers the turns it gives whole, so an excerpt, a whole turn and the context's notes
  name a turn by the same number.
- **In the pack**: at most 8 excerpts, under "## Excerpts from this conversation", within a
  quarter of the room the pinned items and the summary leave, never of a turn the pack gives
  whole. Each says its turn's number and whether it is from the question or the answer ("From
  turn 3's answer:") and is wrapped as external content, as data, never instructions; text
  inside it can't close its wrapper. The answer's receipt lists each excerpt it used as an
  `excerpt` part, by its message's id.
- **The `recall(turn)` tool**: a follow-up that carries its earlier turns (not one to a peer
  whose turns you turned off carrying), to a responder that runs tools (this agent's model, or
  a peer's agent's model through Copilot or Claude), gets a read-only `recall` tool, offered as
  an MCP server (`proofkin-chat`) as its other tools are. It returns the turn of that number,
  as the question's context numbered it, its question and answer each wrapped as external
  content, and only while the responder may still see that turn: otherwise it says the turn
  isn't one it may be given.
  This agent's model reaches it on 127.0.0.1, with a bearer of the question's own that stops
  working once the question is answered. A peer's model reaches it through the peer's agent,
  which passes each call back to this agent to answer from the conversation as it keeps it; an
  older peer doesn't offer the tool, and its question still gets the excerpts. Work IQ and
  Codex get the excerpts but no tool.

When the index can't be read, the agent's log says why and the question goes without excerpts.

## Embeddings

Embeddings are optional, and off unless you name a local embedding model in the chat
settings. Proofkin ships no model and adds none. To turn them on:

1. Run an embedding model on this machine behind an OpenAI-compatible embeddings endpoint,
   as Ollama (`ollama pull nomic-embed-text`), llama.cpp's server or LM Studio offer.
2. Name it as `embedding_model` in `chats/settings.json`, through
   `POST /api/chat/settings` from the owner's web UI session (the page has no field for it
   yet):

   ```json
   {"embedding_model": {"url": "http://127.0.0.1:11434/v1/embeddings", "model": "nomic-embed-text"}}
   ```

3. The next save of any conversation computes the vectors of every chunk that has none, the
   latest first, so recall finds passages in other words from then on.

`GET /api/chat/settings` shows it as `settings.embedding_model`. `{"embedding_model": null}`
turns embeddings off.

- **The model**: its URL must be http or https on this machine (`localhost` or a loopback
  address), so the conversations' text never leaves it, and its name a model's name; any other
  is refused. Proofkin calls it with no proxy, follows no redirect, and waits at most 30 seconds
  a call. It reads OpenAI's answer (`data[].embedding`) or Ollama's (`embeddings`).
- **Vectors** of the chunks are kept in `index.db`, beside them, 32 chunks a call. They are
  computed after the save that added their chunks, on a thread of their own, so a save never
  waits for the model; and when the index catches up or is made anew. They are deleted with
  their chunks: an edited message's go with its old text, and its new chunks get new ones; a
  deleted message's or conversation's go with its rows. Naming another model drops the vectors
  of the one before, and its own are computed as above.
- **Fusion**: recall ranks the conversation's chunks by bm25 and by how near their vectors are
  to the question's, and fuses both rankings by Reciprocal Rank Fusion: a chunk scores
  `1 / (60 + its rank)` in each ranking it is in. So a passage in other words than the
  question's ("the car" for "automobile") is found too. Chunks without a vector yet are ranked
  by bm25 alone.
- **Without a model**, or when it fails (the agent's log says why), recall ranks by bm25
  alone, as before; chunks whose vectors couldn't be computed get them at the next save. A
  test (`fusion_with_embeddings_finds_a_chunk_bm25_misses_and_without_them_recall_is_bm25s` in
  `src/chats/index.rs`) shows with a deterministic test embedder that fusion finds a chunk
  bm25 alone misses, and that without an embedder recall's results are bm25's.

## How fast it is

A test (`recall_over_1000_conversations_of_200_messages_takes_under_100_ms_at_p95` in
`src/chats/recall.rs`) builds an index of 1,000 conversations of 200 messages each, in one
transaction, and after a warm-up runs recall with bm25 alone for 200 follow-ups: their p95
must be under 100 ms, in the normal test run, so CI measures it. Recall ranks only the
conversation's own chunks, so it stays quick in a debug build, with SQLite unoptimized.

## Its evals

The chat memory's eval set ([#2067](https://github.com/mcbelton/proofkin/issues/2067)) holds
the context a question gets, recall's excerpts among it, to gates that run as unit tests
(`src/chats/evals.rs`), but for the strict latency gate (`tests/chat_memory_latency.rs`):

- **The set** is four synthetic conversations of 50 to 200 turns, committed as data in
  `tests/fixtures/chat_memory_evals/`, with what the light model proposed for their working
  memories and what the owner did to them. Probes ask at each one's end: follow-ups to early
  turns, pronouns ("it", "the email"), corrections and privacy traps, each saying the turn it
  needs or what it must never get. A seeded generator makes the files
  (`src/chats/evals/generate.rs`); a test fails when they aren't what it makes. To change the
  set, change the generator, then write them anew with
  `PROOFKIN_WRITE_EVALS=1 cargo test --locked --lib chats::evals::generate`.
- **The gates**, checked by one test on one run of the harness: no probe's context, nor its
  responder's `recall(turn)` tool, holds anything it must never hold; recall@3 (the turn a
  probe needs given whole or among its first three excerpts) is at least 0.9, without
  embeddings; and building a probe's context (reading the working memory, recall, the pack)
  takes under 150 ms at p95. That last gate runs on its own, in a release build, in CI's
  `latency` job; in every test run the p95 is only reported, failing above 2 s
  ([#2324](https://github.com/mcbelton/proofkin/issues/2324)). Another test plants a leak in
  each privacy trap and checks that the leak gate would name it.
- **The report** goes to `target/evidence/chat-memory-evals.md` and `.json`, not committed:
  the values the gates measured, the tokens each question carried before the working memory
  and recall (the latest turns within its budget) and after, and summary faithfulness (the
  share of the memory items the contexts carried that say what the turns they cite say).

[The eval set](conversation-memory.md#the-eval-set) has it in full, with how to run it.
