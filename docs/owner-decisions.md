# Your decisions

When you decide something in a [lead session](../README.md#lead-sessions), such as
"release on Tuesdays only" or "always run heavy steps on #devboxes", its lead can propose to
keep it, in your own words. Once you approve, the decision is a line of your knowledge topic
`owner-decisions`, which the leads, the plan drafter and the boss's delegated judgment
read pinned first (section 2). Nothing is kept without your approval, the topic is private, and
you can edit or delete any line of it on the Knowledge page.

## 1. The topic

`owner-decisions` is a topic of your profile's knowledge base, in readable Markdown: one decision
a line, each with its date and where it was said.

```text
# Owner decisions

- Release on Tuesdays only. (2026-12-08 10:15:02 UTC, in a lead session)
- Run heavy steps on #devboxes only. (2026-12-09 08:02:44 UTC, on the Knowledge page)
```

- **The decision** is one line of at most 300 characters, in your words, saved with its secrets
  redacted.
- **Its date**, in UTC, is when you said it: the time of your message the lead took the words
  from, or the time you saved the line on the Knowledge page.
- **Where it was said** is `in a lead session` or `on the Knowledge page`: never which
  session, nor what else was said there (section 6). A decision kept before the Develop tab
  was named Lead still says `in a Develop session`.

The first decision you approve makes the topic. From then on it changes one line at a time, and
only as you say: when you approve a lead's proposal (section 4), or edit or delete a line on the
Knowledge page (section 5). A decision added goes at the end, one changed stays in its place, and
the other lines stay as they are. Only lines in this form are decisions: a line of another form
that you wrote into the file yourself stays as it is, but no one reads it as a decision, and the
Knowledge page doesn't list it.

Nothing else writes the topic, replaces it or removes it, and each refusal says why: a plan
step's `save=owner-decisions` is refused when the plan is read, and so are `proofkin kb add` and
`proofkin kb remove`, an import from Microsoft 365, keeping a topic shared with this agent under
its name, and a lead's `release_notes` into it. The Knowledge page has no **Delete topic** for
it, and its API refuses to delete it whole. No peer can change it.
`proofkin kb show owner-decisions` prints it.

## 2. Who reads it

These models of this agent's own read your decisions pinned first, where the table says, under
*The owner's decisions*: what the model is to do with them, then their lines inside the
external-content envelope ([security model](../README.md#security-model)).

| Who | Where | What it is told to do with them |
| --- | --- | --- |
| A lead | The prompt of each of its turns that runs on this agent, right after the lead's instructions and before the session and its conversation; and the answer of its `lessons` tool, before the planning lessons | Keep to them in what it plans, files, runs and reviews, the newer where two disagree; what you say in the session holds over them. Don't copy them into issues, plans or reviews. |
| The plan drafter | Its prompt, ahead of the [lessons from earlier runs](../README.md#plans-learn-from-their-runs), for every plan it drafts: from the web UI, `proofkin plan draft`, the `draft_plan` MCP tool or a lead's `draft_plan`, but for a lead's turn that runs on a peer (section 3) | They outrank any lesson from earlier runs. Keep the plan to them, the newer where two disagree, unless your goal or note says otherwise. Don't copy them into the plan: its steps go to peers. |
| The boss's delegated judgment | Its review of a [delegated sign-off](../README.md#evidence-driven-development-with-agents), before the review files and the excerpts of the work; and its review of the pull request comments a worker [declined](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan), before the plan task, the threads and the diff | Judge the work by them too, the newer where two disagree: don't ask for a change that goes against one, and a declined comment that asks for what one rules out doesn't hold. Don't quote them: a list of changes goes to the peers that redo the work, and the reasons are posted on GitHub. |

A prompt carries the last decisions of the topic that fit in 6,000 characters, in the topic's
order, each one's words cut to 300 characters and where it was said to 120, with secrets
redacted. With no decisions, a prompt has no such part.

## 3. It is private

`owner-decisions` is private and marked personal, however the topic was made (a file you put in
the knowledge folder yourself too), until you give it another
[sharing scope](knowledge-sharing.md). Under **Knowledge**, its line shows **Private**, and its
**Sharing** has **Personal** checked and says that your decisions start private and marked
personal.

- **No peer's prompt has it**, not even the prompt of one of your own peers. A plan step that
  names it in `context=` runs without it, and its card names it by its name, scope, size and
  SHA-256, never its text; `context=all` leaves it out without naming it.
- **A lead turn that runs on a peer reads none of it**: its prompt has no decisions, its
  `lessons` tool answers with the lessons only, the plans its `draft_plan` drafts are drafted
  without them (the plan goes back to the peer's model, whatever goal it gave), and it can't
  propose a change to them.
- **A digital worker's memory doesn't take it** while it is private: `proofkin worker memory`
  refuses it in `--context`. It is never a worker's lessons topic (`--lessons`).
- **Delegated knowledge approvals never share it.** It stays marked personal when you give it
  a scope, until you clear **Personal**, and
  [delegated knowledge approvals](knowledge-sharing.md#5-delegated-knowledge-approvals) never
  cover a topic marked personal.

It goes into a peer's prompt only once you share it: open `owner-decisions` under **Knowledge**
and choose another scope under **Sharing**. From then on it is shared as any topic is, whole: a
step's `context=` takes it to the peers within that scope, and to another peer only once you
approve, and a worker's memory can copy it. The models that read it are still told not to copy
your decisions into what they write (section 2).

## 4. The lead's remember, update and forget

A lead proposes to keep, change or forget a decision with three lead tools. Its
instructions ([skills/lead.md](../skills/lead.md), section 9) tell it to propose `remember` when
you state a decision that should hold beyond the session, in your words, and `update` or
`forget` when you change or drop one.

| Tool | Its arguments | What it proposes |
| --- | --- | --- |
| `remember` | `decision`: your words; `contradicts`, optional | Keeping a new decision. |
| `update` | `decision`: the decision to change; `to`: your words; `contradicts`, optional | Changing a decision to what you say now. |
| `forget` | `decision`: the decision to forget; `because`: your words that ask for it | Forgetting a decision. |

### Your own words

The lead quotes the words that decide (`remember`'s `decision`, `update`'s `to`, `forget`'s
`because`) from one of your messages in the session: one you sent, or your note with your answer
to a request. The agent finds them in your newest message that has them, whatever their case,
spacing, curly quotes or closing stop, but never as part of a word. It keeps them as you wrote
them, on one line, with secrets redacted, dated with that message.

Words that aren't yours are refused, and the call asks you nothing: words from what a tool
returned (an issue, a pull request, a log), from the lead's own answers or requests, or from
what happened to what the session made. So are words of more than 300 characters: the lead
quotes the part that decides.

`update` and `forget` name the decision by its words or its whole line, as your decisions list
it. A name that fits none of them, or several that differ, is refused. `remember` is refused for
a decision you have already (the same words, whatever their case, spacing or closing stop), and
`update` for words the decision says already.

### What it goes against

When what you say goes against an earlier decision, the lead names that one in `contradicts`. It
must be one of your decisions, named as `update` and `forget` name theirs, and for `update`
another than the one it changes. The request says so, as in *remember the decision "Always run
heavy steps on #devboxes", which goes against the earlier decision "Run heavy steps anywhere."*,
and the card shows the earlier decision, with when and where you said it.

### Ask me first, always

Each call asks you first and ends the lead's turn: nothing is saved until you approve. Every
change tool does that in a session set to **Ask me first**, the default; these three ask first in
a session set to **Act on its own** too, and the lead is told so. While the request waits, it
saves nothing and the session takes no new message. A request you reject saves nothing either.
A lead turn that runs on a peer can't propose one: your decisions are private to this agent.

### The card

The request is a card in the conversation, titled *Remember a decision of yours*, *Change a
decision of yours* or *Forget a decision of yours*:

- **Decision**: for `remember`, the decision in your words, with the time of your message they
  came from and **Show your message**, which goes to it; for `update` and `forget`, the decision
  it changes or forgets, with when and where you said it.
- **Change it to** (`update`) or **You said** (`forget`): your words, with your message, as
  above.
- **Goes against**: the earlier decision it contradicts, with when and where you said it.

Every word is set as text, never as markup. The card says that your decisions change only as you
approve, and that you can edit or delete them under **Knowledge › owner-decisions**. Its buttons:

- **Approve** makes the change as the lead proposed it.
- **Edit decision…**, for `remember` and `update`: opens the decision in a field, one line of at
  most 300 characters. **Approve as edited** approves it as you word it there, still dated with
  your message; left as it was, it approves it as proposed. An empty field is refused before
  anything is sent. `forget` has no words to change.
- **Reject…** opens a note for the lead (optional), then **Reject**.

One of the two forms opens at a time. A button says so while it runs (*Approving…*), and a
refusal shows under the card in the agent's words, keeping what you typed. This agent then makes
the change in a task of its own: the card says *Approving…* until it is made. Your answer, with
what came of it, is the lead's next message: *I approved your request to forget the decision "Run
heavy steps anywhere.": it is no longer among my decisions.*, or, for a decision you reworded,
*I reworded the decision as "…" and approved your request to …*.

### What approving does

- `remember` adds the decision at the end, said `in a lead session`, dated when you said it.
- `update` changes the decision in its place to your new words, dated when you said them.
- `forget` removes its line.

If the decision was changed or deleted since the lead asked (on the Knowledge page, say), or the
same decision was kept meanwhile, approving changes nothing and the request still waits: its card
shows why, with **Try again**, which approves it again as you did, in your words if you edited it
(the card says so). A page opened since doesn't know your words: it offers **Approve** and
**Edit decision…** again. Reject it, and the lead is told why: *I rejected your request to ….
Approving it had failed: …*.

## 5. On the Knowledge page

Open `owner-decisions` under **Knowledge**. It lists your decisions in the topic's order, each
with its words, then when and where you said it (*Said …, in a lead session*). It has no
**Add**: a lead proposes a decision from your words, and it is kept once you approve. With no
decisions, it says how they are kept.

- **Edit decision** puts the decision's words in a field in their place: one line in your own
  words, at most 300 characters. **Save decision** saves it in its place, dated now and said
  `on the Knowledge page`, with secrets redacted; **Cancel** leaves it as it is, and so does
  saving it unchanged, which keeps its date and where it was said. The button says *Saving…*
  while it saves. An empty field is refused before anything is sent, and a refusal shows under
  the field in the agent's words, keeping what you typed.
- **Delete decision** asks first, then deletes the line: the leads, the drafter and the
  delegated judgment no longer read it, and your other decisions stay as they are.
- There is no **Delete topic**: your decisions go one at a time, and the agent refuses to delete
  the topic whole.
- A decision changed or deleted meanwhile, by a lead's proposal you approved, say, is *no longer
  in owner-decisions*.

The dialog's **Sharing** sets the topic's scope (section 3). Each edit and delete is in the audit
log (section 7).

## 6. A session's conversation stays its own

A lead's prompt has its own session's conversation and nothing of another session's. What you
decide in one session reaches the others only as a decision you approved: a line that says it was
said `in a lead session`, never which session, nor what else was said there. Archiving or
deleting the session leaves the decisions you approved in it; edit or delete them on the
Knowledge page.

## 7. The audit log and the activity feed

Each answer to a lead's proposal is a line in the profile's [audit log](../README.md#audit-log).
It names the proposal by its size and SHA-256, never its words, and the session by its id, never
its title, which may be your first message:

```text
Lead: remembered a decision of yours, as you approved (lead session 4be0c1d2e3f40516)
Lead: changed a decision of yours, as you reworded and approved it (lead session 4be0c1d2e3f40516)
Lead: forgot a decision of yours, as you approved (lead session 4be0c1d2e3f40516)
Lead: you rejected remembering a decision of yours (lead session 4be0c1d2e3f40516)
Lead: couldn't forget a decision of yours (lead session 4be0c1d2e3f40516): that decision isn't among the owner's decisions any more: it was changed or deleted since the lead asked
```

A line written before the Develop tab was named Lead starts with `Develop:` instead.

The activity feed says the same of each approval, naming the session by its title instead; a
rejection isn't in it. Each edit or delete on the Knowledge page is an audit line too, naming the
lines by their size and SHA-256:

```text
Knowledge: alice changed one of their decisions (owner-decisions) on the Knowledge page
Knowledge: alice deleted one of their decisions (owner-decisions) on the Knowledge page
```

The session keeps the lead's calls of these tools, and its requests, with secrets redacted.

## 8. The API

These routes of the web UI's API answer only with the page's access token:

| Route | What it does |
| --- | --- |
| `POST /api/develop/approvals/{id}` | Answers a lead's request: `{"approve": true}` makes the change as the lead proposed it; `{"approve": true, "decision": "…"}` approves a `remember` or `update` as you word it, one line of at most 300 characters; `{"approve": false, "note"?}` rejects it. A `decision` that rejects, or that answers a `forget` or another tool's request, is refused with 400. An approval answers at once with `approving`; the change is made in the background (see [Lead sessions](../README.md#lead-sessions)). |
| `GET /api/kb/owner-decisions` | The topic, as `GET /api/kb/{topic}` answers any topic, with `decisions`: each one's `id` (the first 16 hexadecimal digits of its line's SHA-256), `text`, `date` (`YYYY-MM-DD HH:MM:SS`, UTC) and `said`. |
| `PUT /api/kb/owner-decisions/{id}` | `{"text": "…"}`: your own wording of decision `id`, in its place, dated now and said on the Knowledge page. Answers `decisions`, as they are now, and `changed`, its new id. |
| `DELETE /api/kb/owner-decisions/{id}` | Deletes decision `id`. Answers `decisions`, as they are now, and `removed`. |

An empty, multi-line or too long decision, or a body with another field, is refused with 400 in
plain words, and a decision that is gone with 404. `DELETE /api/kb/owner-decisions`, the whole
topic, is refused with 400.

In a session (`GET /api/develop/sessions/{id}`), a request's `arguments` hold the proposal: your
words (`remember`'s `decision`, `update`'s `to`, `forget`'s `because`), with `said_ms`, when you
wrote them; and the whole line of each decision it names (`update`'s and `forget`'s `decision`,
and `contradicts`).

## Tests

The claims in [owner-decisions-topic.json](../evidence/claims/owner-decisions-topic.json),
[1763-owner-decisions-tools.json](../evidence/claims/1763-owner-decisions-tools.json) and
[1767-owner-decisions-ui.json](../evidence/claims/1767-owner-decisions-ui.json) name their tests.
Among them:

- `lib::knowledge::decisions::nothing_writes_the_owners_decisions_but_a_change_of_one_line`: the
  topic changes one line at a time, and nothing writes it whole.
- `agents::owner_decisions_never_reach_a_peers_prompt_even_with_context_all`,
  `lib::ui::develop::turns::a_lead_turn_on_a_peer_reads_none_of_the_owners_decisions`,
  `lib::plan_draft::a_plan_drafted_for_a_peer_reads_none_of_the_owners_decisions` and
  `factory::a_workers_memory_copies_its_topics_with_their_marks_from_its_owner`: it is private.
- `lib::ui::develop::turns::a_decision_is_pinned_first_in_a_new_sessions_lead_prompt_and_the_drafters`
  and `lib::signoff::the_delegated_reviews_read_the_owners_decisions_pinned_first`: who reads
  it, first.
- `lib::develop::the_lead_is_told_to_propose_the_owners_decisions_from_their_own_words`,
  `lib::ui::develop::remember::a_decision_the_owner_states_is_remembered_once_approved_and_read_from_then_on`,
  `lib::ui::develop::remember::a_proposal_waiting_or_rejected_saves_nothing_and_none_is_of_words_not_the_owners`,
  `lib::ui::develop::remember::forget_and_update_change_a_decision_only_once_approved_even_on_its_own`,
  `lib::ui::develop::remember::a_proposal_names_the_decision_it_goes_against_and_the_owner_may_reword_it`
  and `lib::ui::develop::remember::the_owners_words_are_found_only_in_their_own_messages`: the
  lead's tools.
- `ui::develop_decision_cards_show_the_owners_words_and_take_approve_edit_or_reject`,
  `ui::the_owner_edits_or_deletes_a_decision_on_the_knowledge_page_audited` and
  `ui::the_knowledge_page_shows_the_owners_decisions_and_edits_or_deletes_them`: the card and the
  Knowledge page.
- `lib::ui::develop::routes::an_approval_answers_at_once_and_its_change_outlasting_the_page_is_still_made`,
  `lib::ui::develop::routes::a_browser_that_goes_mid_approval_doesnt_stop_its_change` and
  `lib::ui::develop::routes::a_change_that_failed_keeps_its_error_and_approving_again_makes_it`
  (claims in [2349-background-approvals.json](../evidence/claims/2349-background-approvals.json)):
  an approval is made in the background, and one that failed is tried again.
