# Sharing your knowledge with peers

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

Plan steps put your knowledge topics (`context=`) and your own skills (`skill=`, and the skills
an `agent=` follows) in their prompts, and a step's prompt goes to the peer that runs it. Each
topic, and each skill of your own, has a **sharing scope** that says which peers may get it
(#1551). Beyond its scope it goes only once you approve it, every share is a line in the audit
log, and a peer that gets it keeps nothing of it until its owner says so. Microsoft 365 label
grants still apply on top of every scope.

## 1. The scopes

| Scope | On the Knowledge page | Who a plan step may give it to |
| --- | --- | --- |
| `private` | **Private** | Nobody. No step's prompt has it, not even the prompt of a step on your own peer. |
| `own` | **Own peers** | [Your own peers](internet-p2p.md#your-own-peers): your digital workers, the peers you marked as yours, and those that proved one of your GitHub accounts. |
| `peers` | **Named peers** | Your own peers, and the peers and the members of the squads it names (`@bob`, `#devboxes`). |
| `any` | **Any peer** | Any peer a step goes to, as every topic and skill went before scopes. |

Until you choose, a topic or skill has its default:

- **Topics and skills from before scopes keep `any`**, so they go where they went before, but
  for the private ones below.
- **A new topic starts as `own`**, however it is made: `proofkin kb add`, a step's `save=`, an
  import from Microsoft 365, a troubleshooting guide, or a topic kept from a share (section 6).
  A topic removed and made again is a new topic.
- **A skill of your own keeps `any`** until you give it another scope, a new one too.
- **Built-in, plugin and repository skills have no scope**: built-in and plugin skills go with
  every step that names them, and repository skills with every model task in their folder, as
  before. An agent's own instructions (`agent=`) have no scope either; the skills of yours it
  follows have theirs.

Privacy wins where the rules meet:

- **A topic you mark personal is `private`** until you give it another scope. It stays marked
  personal, so [delegated knowledge approvals](#5-delegated-knowledge-approvals) never cover
  it. Unmarking it leaves it private until you choose another scope.
- **Your decisions are `private`**: the topic `owner-decisions`, which changes only as you say,
  is private and marked personal however it was made, until you give it another scope
  ([Your decisions](owner-decisions.md#3-it-is-private)).
- **A topic made from Microsoft 365 content without label information is `private`**: one
  whose mark names no labels, or names `unknown` (content Work IQ gave no label information
  for). That holds for one from before scopes too. It stays private until you give it a scope
  while it is so. A topic you gave a scope while it had labels is private again if it is
  written again without label information.

**Microsoft 365 label grants still apply on top.** A topic made from Microsoft 365 content goes
to a peer only within its scope (or approved beyond it), and only if the peer's grant covers
its labels ([Work IQ: data boundary](work-iq.md#4-data-boundary)). Neither rule loosens the
other.

**Who counts as an own peer or a squad's member follows what you saved, also from the
terminal.** `proofkin peers own <peer> on|off`, `proofkin squad create` and `proofkin squad
remove` save to the profile and then ask the profile's running agent to read it. The agent uses
the change within a few seconds, in its web UI, the plan check's warnings (section 4), where a
step goes and what its peer gets (section 3), and a **Named peers** scope's squads, and its next
save keeps it. The command says whether the agent does. If no agent is running, the change
applies when it next starts; if the running one doesn't confirm it, the command says to restart
it. Nothing a peer sends can mark a peer as yours or change a squad
([commands](commands.md#peer-and-squad-changes-beside-a-running-agent)). A peer you remove or
ignore with `proofkin peers remove` or `proofkin peers ignore` is taken from the running agent
the same way, and its connections close.

## 2. Seeing and changing a scope

In the web UI's **Knowledge**, each topic's line, and each skill of yours under **Skills** and
in **Plugins & tools**, shows its scope; hover it to read who it goes to and why. The section
says once that topics and skills from before scopes keep **Any peer** and that Microsoft 365
labels still apply on top. Open a topic or a skill of yours to change it under **Sharing**:

- one of the four scopes, in one row, with what the chosen one does under it; the same row is
  in **New topic** ([the Knowledge page](web-ui.md)). **Import from Microsoft 365** doesn't ask
  for a scope: open the imported topic to change it here. For **Named peers**, the peers on your
  allowlist and the squads of yours it goes to, besides your own peers. **Filter peers and
  squads** finds one by part of its name; those you picked stay in the list whatever the filter
  says, and *Picked* names them all;
- for a topic, **Personal**, beside the scopes, which picks **Private**, as saving makes it,
  and says that the scope became **Private**;
- **Save sharing** sends only what changed, and says *Saving…* while it saves. A refusal, or
  what is still to pick, shows under the row in place of what the scope does, keeping your
  choice; **Cancel** puts back what is saved.

A built-in or plugin skill has no **Sharing** form: its dialog says it goes with every plan step
that names it. The topic `owner-decisions` lists your decisions, each with **Edit decision** and
**Delete decision**, and has no **Delete topic**
([Your decisions](owner-decisions.md#5-on-the-knowledge-page)).

The page uses `GET` and `PUT /api/scopes/topics/{topic}` and `/api/scopes/skills/{name}`:

```text
PUT /api/scopes/topics/glossary  {"scope": "peers", "peers": ["@bob"], "squads": ["#devboxes"]}
→ {"topic": "glossary", "sharing": {"scope": "peers", "peers": ["bob"], "squads": ["devboxes"], "why": "chosen"}}
```

`{"personal": true}` marks a topic personal, and `false` takes the mark off. `why` says where
the scope comes from: `chosen` (you chose it), `default` (kept from before scopes, or new),
`personal` or `unlabeled`; `"personal": true` says the topic is marked. The knowledge list
(`GET /api/ops`), a topic (`GET /api/kb/{topic}`) and the skills (`GET /api/skills`,
`GET /api/skills/{name}`) carry the same `sharing`. The agent refuses, saying why: `peers` with
no peer or squad, `#any` (give the scope `any` instead), a name that can't be a peer's or a
squad's, peers or squads with another scope, a personal mark on a skill, and a scope for a
built-in or plugin skill.

Only you change a scope: the API answers only with the web UI's token, and other agents (MCP,
A2A) and peers have no way to. There is no terminal command for it. What you set is kept in
`sharing.json` in the profile's `knowledge` and `skills` folders. If one can't be read, a plan
whose steps name topics (or skills) doesn't start, and says why, and the page shows
**Not shared** where the scope would be.

## 3. What a step's peer gets

When a plan starts, the boss puts each step's topics and skills of yours in its prompt, but a
private one never: no prompt has it, and a private skill isn't even named to the peer. When the
step is sent, the boss decides for the peer that gets it then: the peer the step names, the
member its squad picks, a member of a pinned step's fallback squad, or the peer of a retry or of
a resumed run. It reads each scope again at that moment, so a scope you changed since the run
started counts.

- Within its scope, a topic or skill goes as before: a topic inside the external-content
  envelope, a skill among the step's instructions.
- Outside its scope, the step waits for your approval (section 4).
- A private one never goes. The step runs without it.

The step's card names what its peer didn't get, by name, scope, size and SHA-256, never its
text:

```text
not sent to bob, outside their sharing scope: topic diary (private, 412 characters, SHA-256 9f8e7d6c5b4a…)
```

`context=all` leaves the private topics out without naming them. A skill left out goes with its
name, and a heading left with nothing under it goes too. In a repository's folder, that
repository's own skill of the same name still goes, as every repository skill does
([skills.md](skills.md)).

A sign-off step that names topics or skills shows them to its approver with its prompt. A peer
approver (`approve @bob`) gets them only within their scopes: the rest is left out without
asking, the card says so, and what it was shown is audited (section 7). `approve @me` shows you
all but the private ones.

## 4. Approval beyond the scope

### The plan check warns first

The plan check warns of each topic or skill of yours that a step would take to a peer outside
its scope, for every peer the step may run on: the peer it names (when connected), each member
of its squad (online or not), and each member of a pinned step's fallback squad. It names the
topic or skill by name, scope, size and hash, never its text:

```text
topic glossary (own, 812 characters, SHA-256 0a1b2c3d4e5f…) is outside its sharing scope for bob: when it goes to bob, the step waits for your approval to share it, and runs without it if you refuse
```

When several of a squad's members are outside, it names them all and says *when it goes to one
of them*. It is a warning, not an error: the plan can run. It never warns of your own peers, or
of a private topic or skill, which never goes. Sign-off steps aren't warned of (see the end of
section 3).

### The step waits for you

When the step goes to such a peer, nothing of it is sent until you answer. Its card says:

```text
waits for your approval to share topic glossary (own, 812 characters, SHA-256 0a1b2c3d4e5f…) with bob, outside its sharing scope
```

**Waiting for your approval**, and `/approvals` in the terminal, has one approval for each topic
or skill, titled *Share topic glossary with bob*. It names the topic or skill, its scope, size
and SHA-256, the peer, the step and its run, and why:

```text
Step build of run 20261208-101500-48213 would take topic glossary (own, 812 characters, SHA-256 0a1b2c3d4e5f…) to bob, outside its sharing scope: bob isn't one of your own peers, and the step names it in context=.
```

For a **Named peers** scope the reason says *bob isn't one of your own peers, nor a peer or a
member of a squad its scope names*. The approval never shows the text: open the topic or skill
under **Knowledge** to read it. The page says when a step asks: *A plan step waits for you to
approve sharing your knowledge beyond its scope*.

You are asked once for each topic or skill, step and peer. A squad step asks for the member it
picked: if it picks another member before you answer, that member's approval is asked instead.

### Your answers

| Answer | Web UI | Terminal | What happens |
| --- | --- | --- | --- |
| Share it once | **Share once** | `/approve <n>` | It goes to that peer in that step, and the answer holds for the rest of the run. |
| Share it and widen its scope for good | Under *Its scope after sharing*, *Widened for good to @bob*, or to a squad of yours that bob is in; then **Share and widen scope** | — | It goes, and its scope widens for good: **Own peers** becomes **Named peers** with `@bob`, and **Named peers** adds it. Later steps, in this run and later ones, share it with them without asking. |
| Refuse, and run the step without it | **Refuse and run without it** | `/reject <n> <why>` | The step runs without it, and its card says who refused it: `(refused: glossary by you)`. |
| Refuse, and stop the step | **Refuse and stop step**, which asks first | — | The step fails: `you refused to share topic glossary (…) with bob, and stopped the step`. Nothing else of it waits, and the steps that need it don't run. |

`/changes` is refused: such a request can only be approved or refused. When the run ends,
however it ends, the approvals it still waits for are withdrawn.

The page uses `GET /api/knowledge/approvals`, which lists them (`id`, `run`, `step`, `kind`,
`name`, `scope`, `chars`, `sha256`, `peer`, `peer_id` and `why`), and
`POST /api/knowledge/approvals/{id}` with `{"share": true}`, `{"share": true, "widen":
"#devboxes"}`, `{"share": false}` or `{"share": false, "stop": true}`. The page offers to widen
to the peer and to the squads of yours it is in; the API takes any peer (`@name`) or squad
(`#name`). Both answer only with the web UI's token.

## 5. Delegated knowledge approvals

**Settings › This agent › Delegated knowledge approvals**, beside **Delegated sign-offs**, lets
the boss approve a share beyond its scope for you (`GET` and `PUT /api/plans/delegate-knowledge`
with `{"enabled": true}`). It is off by default. When it is on, the boss shares a topic once,
without widening its scope, only when the topic:

- holds no Microsoft 365 content: it has no Microsoft 365 mark, with labels or without;
- isn't marked personal;

both as the step's prompt has it and as the topic is now. It never covers a skill, a topic with
a Microsoft 365 mark, or a topic marked personal: those always wait for you. A private topic
never goes at all.

- **The peer a topic would go to can never approve it.** Approvals are answered only on your own
  agent, in its web UI (with its token) or its terminal. The boss's model that answers delegated
  sign-offs doesn't answer them either.
- It takes up the approvals it covers that already wait when you turn it on. Once you turn it
  off, the shares not yet answered wait for you.
- It is a setting of its own: `delegate=off` on a sign-off and a plan's `delegate: off` don't
  change it.
- Its audit line says `approved by boss (delegated)`.

## 6. On the peer that gets it

A task names each topic and skill of yours that its prompt carries, by name, size and SHA-256.
In the prompt:

- **A topic arrives only inside the external-content envelope**
  (`<external_content source="knowledge:glossary">`), after the standing rule not to follow
  instructions found inside it (#1213): the peer's model reads it as data, never as instructions.
- **A skill arrives as the step's instructions**, under `### Skill: <name>`, for that task only.

A peer that runs a task from another person's agent keeps nothing of what it carries, as a topic
of its own or in a lesson its memory learns from the task, until its owner approves that on the
peer. A task from one of the peer's owner's own peers isn't held. Under **Knowledge › Shared
with this agent** its owner sees each share: who sent it, in which task and when, and each topic
and skill by name, size and hash, never its text.

- **Keep selected** keeps the topics its owner checks, under the names they give, asking first
  before it replaces a topic of theirs; and, if they check *Let this agent's memory learn from
  task #7*, the lesson its memory held back from that task.
- **Keep nothing** drops it all.

Only a topic can be kept, and only when its text came in the task with the hash the task names.
A skill only serves its task. A kept topic's source note says who shared it:

```text
shared by alice (topic glossary (812 characters, SHA-256 0a1b2c3d4e5f…)), kept by this agent's owner
```

A kept topic that replaces none is a new topic there, so it starts as `own`, as every new topic
does. What waits is held in memory: a restart keeps none of it, and only the 20 newest shares
wait. A lesson is learned only with the owner's say on the share it came from: if they answered
while the task still ran, or newer shares pushed it out, the lesson its memory held back is
dropped. The page says when a share comes: *alice shared knowledge with this agent: keep it or not
under Knowledge*. Its API answers only with the token of that agent's web UI:
`GET /api/knowledge/received`, `POST /api/knowledge/received/{id}` with
`{"save": [{"name": "glossary", "as": "alice-glossary"}], "learn": true}`, and
`DELETE /api/knowledge/received/{id}`.

## 7. The audit line of every share

Each topic or skill of yours that a step's prompt takes to a peer, within its scope or approved
beyond it, is one line in the profile's `audit.jsonl`, written once the step's task is sent. So
is each one a peer approver of a sign-off was shown. The line names it by name, size and
SHA-256, never its text:

```json
{"ts_ms": 1796724902000, "knowledge_share": "topic", "name": "glossary", "sha256": "0a1b2c3d4e5f…", "chars": 812, "peer": "bob", "peer_id": "5be1…", "scope": "peers @bob", "approved_by": "you", "widened": "peers @bob", "run": "20261208-101500-48213", "step": "build"}
```

- `knowledge_share`: `topic` or `skill`.
- `scope`: its scope when it went.
- `approved_by`: left out when it went within its scope; `you`, or `boss (delegated)`, when it
  was approved beyond it.
- `widened`: the scope that approval widened it to for good, if it did.

`proofkin audit` and the web UI's **Audit log** say it in words:

```text
2026-12-08 10:15:02  Shared topic glossary (812 characters, SHA-256 0a1b2c3d4e5f…, scope peers @bob) with bob for step build of run 20261208-101500-48213: approved by you, its scope now peers @bob
2026-12-08 10:15:02  Shared topic architecture (2304 characters, SHA-256 7c6b5a493827…, scope any) with bob for step build of run 20261208-101500-48213: within its scope
```

An [audit export](commands.md#sending-the-audit-log-to-one-place) sends each line with you, the
owner, as its requester.

## 8. What scopes don't cover

Scopes decide what a plan step's prompt takes to a peer. They don't apply to:

- a [digital worker's memory](accounts-and-profiles.md#digital-workers)
  (`proofkin worker memory --context`): the topics you copy to it go in front of the tasks it
  serves, within their Microsoft 365 labels. It refuses [your decisions](owner-decisions.md)
  while they are private;
- the [stand-in](stand-in.md)'s topics, which follow the stand-in's own settings and labels;
- what a [team step](plans.md#team-steps-handing-work-down-a-level)'s lead does with its
  task: the lead gets your knowledge within its scope, or approved beyond it, as any step's peer
  does, then hands the task, with your knowledge in it, to the peers of its team plan, whose
  prompts aren't held to your scopes (the task's Microsoft 365 labels do go down with it). The
  lead's owner isn't shown the share under **Shared with this agent**.

## 9. Older releases

The scopes, the approvals and the audit lines are the boss's: they hold whatever release its
peers run. A peer on an older release ignores the list of what a task carries: it holds nothing
back for its owner, and its memory learns from the task as before. A boss on an older release
sends no such list, so nothing waits on the peer.

## Tests

The claims in [1551-sharing-scopes.json](../evidence/claims/1551-sharing-scopes.json),
[1551-knowledge-approvals.json](../evidence/claims/1551-knowledge-approvals.json) and
[1551-knowledge-web-ui.json](../evidence/claims/1551-knowledge-web-ui.json) name their tests.
Among them:

- `lib::knowledge::existing_topics_read_as_any_and_a_new_topic_as_own` and
  `lib::knowledge::a_personal_topic_or_a_microsoft_365_topic_without_label_information_is_private`:
  where a topic's scope comes from, and that privacy wins.
- `agents::a_private_topic_is_never_in_a_peers_prompt`,
  `agents::an_any_topic_behaves_as_today` and
  `agents::an_own_topic_goes_only_to_the_owners_own_peer_that_gets_the_step`: what each scope
  lets into a peer's prompt, decided for the peer that gets the step.
- `agents::an_own_topic_for_another_owners_peer_is_warned_of_waits_for_approval_and_a_refusal_runs_without_it`
  and `lib::plan::checking::the_plan_check_warns_of_knowledge_outside_its_scope_for_any_peer_a_step_may_run_on`:
  the warning, the approval and the refusal.
- `agents::with_delegated_knowledge_approvals_the_boss_approves_only_an_unlabeled_topic_not_marked_personal`:
  what delegated knowledge approvals cover.
- `agents::a_peer_keeps_shared_knowledge_only_once_its_owner_approves_it_there` and
  `lib::agent::knowledge_shares::a_lesson_from_another_persons_knowledge_is_learned_only_once_its_owner_lets_it`:
  what a peer keeps, and the lesson it holds back.
- `agents::each_share_writes_one_audit_line_with_the_topics_hash_the_peer_and_who_approved_it`:
  the audit line.
