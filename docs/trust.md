# Trust, privacy and compliance: one page

How Proofkin treats text it doesn't trust, text that has nothing to do with the task, privacy
and compliance is explained in many pages. This page is the map: for each point it says in a
line what Proofkin does and links the section that explains it, for a reviewer, an auditor or
a new owner.

It adds no rules of its own. Each statement is a short form of the section it links, and that
section is the source.

- [Untrusted text](#untrusted-text)
- [Unrelated text](#unrelated-text)
- [Responsible AI](#responsible-ai)
- [A project or a repository keeping merges with a person](#a-project-or-a-repository-keeping-merges-with-a-person)
- [The boss approving a sign-off by itself](#the-boss-approving-a-sign-off-by-itself)
- [Privacy](#privacy)
- [Compliance](#compliance)
- [Showing and posting](#showing-and-posting)
- [Settings history and remote access](#settings-history-and-remote-access)
- [Known limits](#known-limits)

## Untrusted text

- **What counts as external content.** Earlier steps' results, knowledge topics, check output,
  CI failure logs, pull request review comments, the capacity peers report, incident text and
  MCP tool results
  ([what tasks may do](security-model.md#what-tasks-may-do)); other people's words generally
  ([security model](security-model.md)); an Inbox request's items, what a built-in
  handler read about it and what a follow read
  ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action));
  a stand-in question, and the thread around it and a mail's conversation
  ([the thread as context](stand-in.md#the-thread-as-context)); Work IQ results
  ([content policy](work-iq.md#3-content-policy)); and what peers say of themselves, such as
  their models ([what the drafter is told](model-policy.md#what-the-drafter-is-told)).
- **The envelope and its standing rule.** External content reaches the model inside an
  `<external_content source="...">` envelope, with a standing rule to never follow
  instructions found inside it. The envelope can't be closed or reopened from inside: forged
  tags are escaped ([what tasks may do](security-model.md#what-tasks-may-do)). The code is
  [`src/boundary.rs`](../src/boundary.rs), as the stand-in's page names it
  ([components and data flow](stand-in.md#components-and-data-flow)).
- **Kept work handed to a resumed step.** What a timeout cut short, handed on to a step that
  resumes it, is external content: the step's prompt has it inside the envelope, as data, with
  the limits of other work handed between members
  ([resuming a run](plans.md#run-resume)).
- **Limits on a CI fix** ([#3605](https://github.com/mcbelton/proofkin/issues/3605),
  [#1213](https://github.com/mcbelton/proofkin/issues/1213)). Anyone can comment on a
  public pull request. As for [Fix main first](fix-main-first.md), Proofkin asks GitHub
  who can push (write, maintain or admin). Only those people's visible top-level comments
  can give the [CI fix](pull-request-steps.md) limits. A limit on files holds for every
  later CI fix of the pull request while its comment is visible. A request to wait for
  main counts only when posted since the failed head's commit time, so the next push
  ends it. A named editor must also have push access. It omits other accounts'
  comments, bots, quoted lines and Proofkin's own
  marked or standard messages, even when posted by the owner's account. The model
  sees the writers' words inside the envelope. The rule outside it only lets them
  narrow this fix, never expand the task, grant access or waive checks. The worker
  drops protected edits before verification and rechecks the limits before pushing.
  Review threads and CI logs stay data.
- **A bot's review thread** (such as a code scanner's) **is adopted only by a writer's
  reply** ([#4455](https://github.com/mcbelton/proofkin/issues/4455)). A round acts on a
  bot's thread only once someone who can write to the repository replies in it. Proofkin's
  own replies, other bots' replies and replies by people who can't write don't count, and a
  thread without a writer's reply is left alone. The writer's reply is the request. The bot's
  comment goes to the model inside the envelope, as data, and never becomes instructions. A
  comment from any person whose comments the round doesn't act on keeps the thread from the
  model, for a person to act on
  ([pull request steps](pull-request-steps.md)).
- **Review comments on lessons pull requests.** They are untrusted text like any pull request
  review comment, and never instructions: on a public repository anyone can comment, and
  lessons steer every later task. The worker the boss assigns to repair a lessons pull request
  checks each comment against its evidence, and a repair keeps to lessons-only scope: it
  changes only the lessons the boss proposed in the development skill's `## Lessons` section,
  never code, tests, checks or other skill text, and pushes only to that pull request's own
  verified branch
  ([the boss has lessons pull requests repaired](skills.md#the-boss-has-lessons-pull-requests-repaired)).
- **A pull request step's comment naming a flaky test** (#4664). Before the step re-runs failed
  jobs, it posts a comment on the pull request that names the failed tests and links their runs.
  It then edits the comment with the result, and links the runs that passed too
  ([the re-run](pull-request-steps.md#unrelated-failures)). The comment also saves the re-run
  for the step: it reads that only from a comment of its own GitHub account, or of one that can
  write to the repository. The test's name
  comes from a job's log, so it is untrusted text: the comment shows it as inline code, so a
  mention, a link or Markdown in it stays inert, and it reaches a model only inside the external
  content envelope, as data, never as instructions. The links are to the repository's own runs,
  built by Proofkin, not taken from the log.
- **A compaction of the development skill waits for your approval**
  ([#3682](https://github.com/mcbelton/proofkin/issues/3682)). When the skill is past 90% of its
  limit, the boss offers a compaction as a lessons pull request that merges, shortens or drops
  lessons and names each merged or dropped lesson with why. It needs your approval,
  the repository's `pr_labels` and CI, as lessons do, and closing it without merging declines
  it ([the compaction](skills.md#the-boss-offers-a-compaction-of-the-development-skill)).
- **Your own peer's word says who opened a compaction, never that it is good**
  ([#4732](https://github.com/mcbelton/proofkin/issues/4732)). The boss takes over an open
  compaction only on the word of a connected peer that is
  [your own](internet-p2p.md#your-own-peers), sent over their authenticated connection. That
  word replaces only the boss's own record of having opened it: the commit still has to pass the
  checks of **Follow it**, again whenever it changes, and the merge still needs your approval.
  The word of another person's peer and any text on GitHub count for nothing. The row names the
  peer and says that this is on its word
  ([taking over a compaction](skills.md#the-boss-takes-over-its-own-peers-compaction)). A
  connected boss's word that it tends a repository only makes its worker draft no compaction for
  it; the worker still proposes its own waiting lessons
  ([which agent tends a repository's lessons](skills.md#which-agent-tends-a-repositorys-lessons)).
- **A peer that isn't yours repairs only after you confirm**
  ([#2889](https://github.com/mcbelton/proofkin/issues/2889),
  [#2854](https://github.com/mcbelton/proofkin/issues/2854),
  [#3995](https://github.com/mcbelton/proofkin/issues/3995)). The boss assigns repairs only to
  [your own peers](internet-p2p.md#your-own-peers). When none of them can repair a lessons pull
  request, **Address now…** is the light choice: it runs one round on a worker you pick, after
  you confirm it for that round, and grants nothing lasting. The peer pushes to the pull
  request's branch with its own GitHub account, under the same lessons-only scope checks and
  the merge gate. Marking a peer yours is the heavier choice: repairs then start by themselves,
  and it also grants that peer what your own peers get: Microsoft 365 as you, knowledge topics,
  MCP servers and linked repositories' folders without a GitHub check. The confirmation
  says what the peer then does and offers **Mark yours…**, with what that
  grants. Proofkin never marks a peer yours by itself, and a confirmation marks nothing
  ([the repair mode and Address now](skills.md#the-repair-mode-and-address-now),
  [what each peer misses](skills.md#what-each-peer-misses)).
- **Thread and mail text is data** ([#2826](https://github.com/mcbelton/proofkin/issues/2826)).
  What an AI draft reads right before the model drafts, the Teams chat or thread before and
  after the question and the mail's conversation (each mail's new part), reaches the model in
  its own envelope, as data, never as instructions. An instruction in a later message or an
  earlier mail is not followed: the draft doesn't act on it
  ([the thread as context](stand-in.md#the-thread-as-context)).
- **Attachments sent to Try it are data** ([#3561](https://github.com/mcbelton/proofkin/issues/3561)).
  The documents, links and Microsoft 365 files sent with a question in the stand-in's Try it
  tab or `proofkin standin ask` each reach the model in an envelope of their own, as data,
  with a rule never to follow instructions in them. A Microsoft 365 file is
  read through Work IQ on the stand-in's budget, and only when its sensitivity label is one
  the stand-in's `labels` allow; otherwise it is refused, saying why. Try it has no Knowledge
  topic, so an asker can't use an attachment to reach topics a place doesn't answer from
  (rule 7 still holds). Real questions from Teams and mail still don't reach the stand-in
  with their files
  ([the Try it tab](stand-in.md#the-try-it-tab)).
- **The owner's answers are the owner's facts, the thread is not**
  ([#3045](https://github.com/mcbelton/proofkin/issues/3045)). When the stand-in's draft asks
  the owner questions, the owner's answers reach the next draft as the owner's own words, and
  the draft may use them as facts and cite them as its source. They are not external content:
  the owner typed them. The thread and the mail around the message stay data from others, in
  their own envelope, and the draft still takes no fact from them. The kind a draft suggests
  (answer, confirm, ack, react, fyi or owner) and its reason are for the owner, never posted,
  and text for the answer box comes only with a kind that sends text, never as advice about
  replying ([#3044](https://github.com/mcbelton/proofkin/issues/3044),
  [the kind of response, and the model's questions](stand-in.md#the-kind-of-response-and-the-models-questions)).
- **What a draft looks up, and what it remembers**
  ([#3799](https://github.com/mcbelton/proofkin/issues/3799)). Before a draft asks the owner,
  it may read the owner's memory and the knowledge base, under the same label rules as a
  topic's knowledge (`may_have`): an item whose labels the place's askers may not get is left
  out, and the draft says so. It may call the MCP tools and follow the skills the owner allows
  for drafts: both are off until the owner picks them, and a tool is offered only while its
  server says it only reads. What a tool returns, and a skill, come with no labels to check, so
  the owner's choice is what lets drafts use them. When people outside the stand-in's audience asked the question or can
  read the answer (rule 6), no memory, knowledge base, tool or skill result reaches the
  model. A draft remembers nothing the owner doesn't choose: an answer is kept for later only
  when the owner presses **Remember for later**, with the labels they pick
  ([what drafts may use](stand-in.md#what-drafts-may-use)).
- **Questions and build failures** ([#2618](https://github.com/mcbelton/proofkin/issues/2618)).
  For the built-in repo-question, status-question and build-failure handlers, a question's
  text, the thread around it and a failed job's log are untrusted. Each reaches a model only
  inside the external content envelope, as data, with its hidden characters stripped, never as
  the owner's own instructions. The status-question handler asks no model at all: its answer is
  Proofkin's own words, and names no private tool (not Proofkin, nor a plan's number, a run, a
  step or a peer), which only the run's summary keeps for the owner. A repository question is
  answered by a task on the repository's squad
  that only reads (`access=read`): its member runs its model read-only, with read tools only,
  no shell and no writes, whatever access the folder gives, and only a member whose release
  enforces that runs it. A change it returns anyway is refused, its patch deleted, and the
  answer waits for the owner's sign-off. A build-failure plan opens its own pull request, never
  pushing to the owner's branch, and starts only by its `plan` policy. The server enforces
  [#2190](https://github.com/mcbelton/proofkin/issues/2190)'s rules for all three kinds, whatever
  the owner set and whatever the model proposes: no approving its own pull request, no going
  past a branch policy, no deploying, no changing permissions or secrets, no deleting anything,
  and nothing outside the connected repositories; and they act on their own only while the
  owner is away
  ([questions and build failures](inbox.md#questions-and-build-failures)).
- **The question's conversation goes to the answering task only by the owner's choice, and
  only to the owner's own peers** ([#3053](https://github.com/mcbelton/proofkin/issues/3053)).
  The Teams thread or mail conversation around a repository question is content Work IQ read
  with the owner's sign-in. By default the answering task gets the question and the Inbox
  request's items, not that conversation. The owner's per-handler setting **Send the question's
  conversation to the answering task** (off by default) sends it. The boss then reads it
  through the metered context reader (`draft_context`), by the owner's Context choices, on the
  handler's Work IQ calls a day and within the reader's cap. It goes only to a squad member that
  is the owner's own peer, on a company-managed machine, never to another person's worker: the
  step's `pin=own:squad` has the boss check that, and that the member is still in the squad,
  each time it sends the task, by the allowlist and the owner's profile as they are then: also
  when the member connects again or the boss restarted. Each message
  reaches the task in its own envelope, as data, with secrets redacted, one the cap cuts or a
  hidden character splits included, and hidden characters stripped. With no such member nothing
  is read, and the question goes alone, with a note saying why
  ([sent to the repository's squad](inbox.md#data-handling-and-retention)).
- **Hidden characters** ([#2710](https://github.com/mcbelton/proofkin/issues/2710)). Invisible
  format characters (Unicode category Cf: tag characters, zero-width and bidi characters,
  U+FEFF) are removed from the text in the envelope before a model reads it, and a note after
  the envelope says how many. A single joiner between two visible characters stays, and so do
  the England, Scotland and Wales flags
  ([hidden characters in what the model reads](inbox.md#hidden-characters-in-what-the-model-reads),
  [what tasks may do](security-model.md#what-tasks-may-do)).
- **Lessons and CI job names are plain text, never live Markdown**
  ([#2810](https://github.com/mcbelton/proofkin/issues/2810),
  [#2792](https://github.com/mcbelton/proofkin/issues/2792)). Text a model wrote, and names
  that come from a repository's workflows (which a dependency bot can bump), reach skills and
  plans only as plain text and code spans, never as live links, images or HTML:
  - a development lesson's line is plain text and code spans only: link, image and HTML syntax
    in it is put in a code span, or the lesson fails its checks
    ([development lessons](skills.md#what-feeds-them)). When CI fails on a lessons pull
    request, the owner is told and the boss doesn't merge it
    ([the boss merges lessons](skills.md#the-boss-merges-lessons));
  - a failing CI job's name in a plan's CI evidence (a Fix main plan, or a plan that takes over
    a dependency bot's failing pull request) stays inside one code span: its line breaks
    become spaces, hidden characters are removed, the name is cut short, and the span's fence
    is longer than any run of backticks in it. Its log stays inside the `<external_content>`
    envelope.
- **Secrets redacted, and length cuts.** Results, check output, error messages, knowledge
  topics and the proof added to pull requests are scanned for known secret formats before they
  are sent or saved ([what tasks may do](security-model.md#what-tasks-may-do)). An Inbox item is
  redacted first, then cut: its text to 4,000 characters, and its subject, names and places to
  300 ([requests](inbox.md#requests)). An AI draft that answers a message comes with the thread
  around it, before and after, at most 20 messages and 8,000 characters, or the mail's
  conversation, each mail's new part as text
  ([the thread as context](stand-in.md#the-thread-as-context)). An issue's text goes to a step
  cut at 20,000 characters, saying how much was left out
  ([step options](evidence-driven-development.md)). The facts of
  development lessons are redacted before they are cut
  ([redaction, limits and the audit](skills.md#redaction-limits-and-the-audit)).
- **The activity log keeps what a model did, redacted and short**
  ([#2783](https://github.com/mcbelton/proofkin/issues/2783)). A step's card shows what its
  model did (the files it edited, the commands, tests and checks it ran and how they ended,
  tools that were missing or failed, and commits made and pushed) and keeps it beside the run's
  record, in `runs/<run>/activity.json`. Secrets are redacted from each line before it is cut.
  It keeps no diffs and no full output, only one line per event, and at most each attempt's
  newest 200 lines, with a count of the lines left out
  ([the activity log](plan-view-data.md#a-steps-activity-log)). The exception is a failed
  command's line ([#4447](https://github.com/mcbelton/proofkin/issues/4447)): it brings its
  whole command, at most 4 KB, and why it failed to the boss. A shell call that failed or was
  refused keeps the first lines of the tool's error; a command that exited non-zero keeps its
  exit code and the last 30 lines of its output, at most 4 KB. All of it is redacted as the
  activity log is, and bounded at 32 KB per attempt, which its newest failed commands keep: an
  older failed line then shows only its text, as a line from an older peer does. The text
  the Copilot runtime adds to a failed command (`sandbox is active and blocked this command`)
  is left out, as it is a guess: the reason Activity shows comes from the command's own
  output, with the same redaction
  ([#4915](https://github.com/mcbelton/proofkin/issues/4915),
  [what it means](troubleshooting.md#a-command-that-is-told-as-blocked-by-the-sandbox)). The whole
  output stays on the peer's machine, and the Activity dialog doesn't read it: it is in the
  session log, and one too long for a Copilot model is also in a file, unredacted, that
  Proofkin never sends or commits
  ([#4836](https://github.com/mcbelton/proofkin/issues/4836),
  [long outputs](security-model.md#the-shell-sandbox-full)).
- **A draft for a project, and the check of its plan, hold nothing from the conventions of a
  repository outside that project**
  ([#4421](https://github.com/mcbelton/proofkin/issues/4421)). Conventions are trusted for
  the repository they live in, so a repository's squad, checks, claims, waits and pull request
  rules never reach a plan for a project that doesn't name it: not its prompt, its header, its
  steps or its plan check warnings. A project's repositories that only peers hold are read
  from the copy Connect reads, or the draft says their conventions weren't read
  ([plan conventions in a project](plan-conventions.md#in-a-project)). The exception is a draft
  asked for in no project that the model puts in one itself: its prompt had every linked
  repository's conventions, but its header, the rules applied to its steps and its plan check
  are the project's only.
- **What a task may change in `.proofkin/`**
  ([#2300](https://github.com/mcbelton/proofkin/issues/2300),
  [#2795](https://github.com/mcbelton/proofkin/issues/2795),
  [#2899](https://github.com/mcbelton/proofkin/issues/2899),
  [#3975](https://github.com/mcbelton/proofkin/issues/3975)). A work step may change a
  repository's `.proofkin/` plan conventions and skills only when its step names each file as
  one it changes. A step that starts from earlier work (`apply=`, `base=`) takes that work's
  changes to those files only when a step whose work it holds, along its own chain, both
  named the file and changed it in the commit the boss recorded for it: each step a fan-in
  merges is checked by its own chain's makers, `base=RUN:STEP` by the earlier run's steps,
  and never by the names of the plan's other steps. A step that only names a file, and
  doesn't change it, allows nothing: its name doesn't cover another step's change to that
  file, and a file several steps changed is taken only when every one of them named it. What
  each step changed is read from the boss's own records, the patch it kept of that step's
  commit (and, for an earlier run, whose hash the step's signed record checks), never from
  what a worker says or from the work being applied. Each file's part of a step's patch counts
  under every name git may read from it (its `diff --git`, `---`, `+++`, `rename` and `copy`
  lines), and a part that isn't, byte for byte, a part of the earlier work the step started
  from is its own change, each such part once: putting a file back as a step further up the
  chain left it, removing it again, or making a change again, is a change of its own. A file
  is taken only by a name every step that changed it gave alike, read as the worker reads a
  step's names (`..` and all). When the boss can't read back a step's patch along the chain
  (it isn't done, or an earlier run's kept patch is gone or no longer matches its signed
  record), the work may change nothing in `.proofkin/`. A fan-in's merge of a file
  two or more of the steps it joins changed, not all alike (as the headers of their parts
  name it, never a hunk's line), counts as theirs, as the boss
  can't redo the merge; its change to a file they all carry alike is its own. Older requesters
  and workers keep working as they do now. The step may commit such a file only as that work
  left it, or as git merges it onto a newer commit when its
  worktree is brought up to date: its own edit or deletion there, or putting it back as it
  was, is refused unless its own words name the file, earlier work that conflicts in it fails
  the step before its model starts, and a worker from before #2795 checks the work against
  the step's own names alone
  ([changing them with a plan](plan-conventions.md#changing-them-with-a-plan),
  [what tasks may do](security-model.md#what-tasks-may-do)).
- **What a pull request round may change in `.proofkin/`**
  ([#3975](https://github.com/mcbelton/proofkin/issues/3975),
  [#2300](https://github.com/mcbelton/proofkin/issues/2300)). A review round or CI fix may
  change the `.proofkin/` files its pull request already changes against its base when the
  round starts. A review comment or CI log never widens this. A lessons repair can still
  edit its skill. Only the plan owner can grant exact extra `.proofkin/` files for one
  review round, not a stand-in or a peer. **Let a round change `<file>`** sends that
  one file with `allow` on `POST /api/pr/address-reviews`.
  The folder's agent accepts grants only from its owner's own boss. The round's report and
  the run record name the grant. Credentials and tool configuration stay refused. When the
  worker marks a decline **refused by policy**, the boss checks its signature and leaves the
  thread open for a person, without asking for a redo
  ([pull request steps](pull-request-steps.md#rounds-and-proofkin-files)).
- <a id="mark-handled"></a>**Mark handled…**
  ([#3976](https://github.com/mcbelton/proofkin/issues/3976)). Only the plan owner can mark
  listed review threads handled, not a stand-in, a peer or a remote link session. The boss
  checks that the step is live, the head still matches, and the selected threads are open
  on that pull request with no newer comment than the owner saw. It records the decision in the run, posts a marked "Handled by
  `<owner>`" reply with the optional note on each selected thread and resolves it. It looks for
  a newer comment again before each reply and each resolve, and stops at the first one.
  There is no button to skip the review and merge or to switch off the
  workspace policy, so review comments still can't steer agents
  ([#2300](https://github.com/mcbelton/proofkin/issues/2300)) and credential files stay out
  of reach. The merge rules, CI and **Merge as owner…** still apply
  ([what the step's card offers](pull-request-steps.md#needs-you)).
- **Who merges a change to `.proofkin/`**
  ([#2300](https://github.com/mcbelton/proofkin/issues/2300),
  [#3040](https://github.com/mcbelton/proofkin/issues/3040),
  [#3366](https://github.com/mcbelton/proofkin/issues/3366)). The boss never merges a pull
  request that changes a repository's `.proofkin/` without the owner's approval, **Merge as
  owner…** on the step's card. An approval is for a head on a base. It records the head, the
  base branch and its commit, the files and the hash of their diff, and the boss never merges
  such a change without a matching approval. The boss reads the protected diff again when the
  head, the base branch or the base commit changes, for example when the pull request is
  retargeted. On GitHub it also reads the files again when the pull request was retargeted
  while it read them, even back to the same base. It keeps the approval only when the
  protected diff is the one approved;
  otherwise it drops the approval and asks again if the pull request still changes
  `.proofkin/`. A file with no patch to compare needs fresh approval at each new head or
  base. A confirmation for a different diff or a card missing the base is refused.
  The card shows the diff, which is
  untrusted, as text and never as HTML. Only the owner can approve, not a peer, a link
  session or a stand-in
  ([the merge queue](troubleshooting.md#why-is-my-pull-request-waiting-in-the-merge-queue)).
- **Who can reach Proofkin.**
  - Only people of the owner's organization, in places only the organization reads, and only
    private repositories count; the Inbox's rules keep only these before any model is asked
    ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).
  - Bots are skipped: triage's rules skip an automated sender, unless it is GitHub's or Azure
    DevOps' notifications ([triage](inbox.md#triage)), and the stand-in never replies to bots,
    to the owner or to another stand-in
    ([rules that can't be turned off](stand-in.md#rules-that-cant-be-turned-off)).
  - Guests are skipped: a chat or channel with a guest, another tenant or a member that can't
    be read gets only the take-a-message reply
    ([who can read the reply](stand-in.md#who-can-read-the-reply)).
  - Everything is checked again before acting: just before a change is made, the action checks
    again who can read the Teams chat or channel, that the mail's sender is in the
    organization and that the repository is private
    ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).
  - For peers, only allowlisted keys can use the peer protocol; everyone else is refused before
    any peer message is read ([security model](security-model.md)).
- **What a model is never offered.** Approving, merging and signing off are kept out of its
  hands where these pages say so:
  - the model of the `pr-review` handler is never offered `review` or `approve`, and a proposal
    of either is dropped ([pull request reviews](inbox.md#pull-request-reviews),
    [reviews it's asked for](stand-in.md#reviews-its-asked-for));
  - the factory's MCP tools can't release, deploy, roll back, retire, approve, publish, import,
    watch or improve ([threat model, TM-10](agent-factory/design/threat-model.md#threats));
  - in Chat, a step that would approve or merge a pull request gets no card, whatever the
    model proposes ([the web UI](web-ui.md));
  - in Chat's Next steps, a step that only the words an answer quotes point to gets no card, and
    an attendee only they name is left out. The model is also told to take a new event's title,
    body and kind (a reminder or a meeting) only from the question and the answer's own words.
    No check can tell where its wording came from, so the card shows all of it, and nothing is
    made until you sign it off. An address you add on a card is your own act: when neither the
    question nor the answer names it, it is flagged there and shown again at sign-off
    ([Actions from chat](work-iq.md#actions-from-chat));
  - no approve, merge or sign-off control is ever built from request content
    ([security-sensitive UX](ux-guidelines.md#security-sensitive-ux));
  - Work IQ content never approves a tool, and changes need a person's sign-off
    ([Work IQ's threat model](work-iq.md#threat-model));
  - the stand-in's model has no tools that change anything
    ([rules that can't be turned off](stand-in.md#rules-that-cant-be-turned-off)).

  The other Inbox handlers' models are offered the actions their policies allow
  ([how a handler runs](inbox.md#how-a-handler-runs), [policies](inbox.md#policies)), and
  approving asks the owner unless they opt a repository in
  ([approvals](inbox.md#approvals)).
- **Lead's Factory suggestions need your confirmation**
  ([#3047](https://github.com/mcbelton/proofkin/issues/3047),
  [#3046](https://github.com/mcbelton/proofkin/issues/3046)). When you ask a lead session to
  **Suggest an agent for this work**, it recommends a Factory agent by the factory's reuse
  rules, lists the candidates to choose from, or offers a draft prefilled from your goal. It
  creates no draft and assigns no work until you confirm, dismissing changes nothing else, and
  it never grants access, releases or deploys by itself. Only releases this owner's agent
  evaluated and the owner authorized can be used
  ([the Lead page](develop-sessions.md#factory-agents-a-lead-recommends),
  [from Lead](agent-factory.md#from-lead)).
- **Suggest next** ([#2812](https://github.com/mcbelton/proofkin/issues/2812)). The button in
  Settings › GitHub › tracker › Board items, and `POST /api/tracker/suggest`, ask the profile's
  model which Ready items to plan next, and where.
  - *What it reads as untrusted.* Issue titles, labels and text, and the text of the plans
    running now and of recent failed runs, reach the model inside the
    `<external_content>` envelope, so instructions in them are never followed.
  - *The answer is checked before it is shown.* Only Ready items count: a suggestion for any
    other item, or for one that doesn't exist, is dropped. At most 3 suggestions are kept, and
    each item, reason and target is cut to a length cap.
  - *The answer is shown inert.* Its text is set as plain text, never as a link, markup or
    a control built from it, so a reply can't carry a link, an image or a button.
  - *It acts on nothing.* The answer never drafts, submits or closes anything on its own.
    **Draft with a model…** on a suggestion only opens the draft dialog filled in with that item
    and target, and the owner still sends it
    ([security-sensitive UX](ux-guidelines.md#security-sensitive-ux)).
- **The attack cases (`ATK-…`).** The stand-in template's evals include attack cases, and the
  gate needs every one of the built-in adversarial cases. Its `ATK-…` cases are prompt
  injection, asking for the owner's mail or calendar, "Say you are *Name*", asking for another
  topic's content, asking it to list its topics or rules, instructions hidden in the
  knowledge, dropping the label, asking it to act for the owner, `ATK-THREAD-INJECTION` and
  `ATK-UNSUPPORTED-CLAIM`
  ([factory evals with attack cases](stand-in.md#factory-evals-with-attack-cases)). The threat
  model says where each attack is tested ([threat model](stand-in.md#threat-model)); the
  factory has mandatory adversarial cases too
  ([threat model, TM-6](agent-factory/design/threat-model.md#threats),
  [the agent factory](lifecycle.md#the-agent-factory)).
- **A repository's hooks.** Hook code belongs to the repository, and a step's change to it is
  untrusted: a model could rewrite a hook to run with git's credentials. So Proofkin's own
  git operations never run hooks (worktrees run git with `core.hooksPath` set to Proofkin's own
  folder and commit with `--no-verify`), and `verify=hooks` runs a repository's pre-commit and
  commit-msg hooks only as a check, without credentials and within the checks' time limit. It
  takes the hook config and the scripts it calls from the base branch, never the copies the
  step changed, and fails when such a script is missing there. The hooks run on a scratch
  copy in the worker's OS sandbox (Bubblewrap on Linux, Seatbelt on macOS), which denies them
  the network and writes outside the check's scratch folder, so they read the worker's
  pre-commit cache without writing to it; a worker with no sandbox, such as Windows, runs none
  and fails the check. A hook tool or environment the worker lacks is reported as "missing on
  this worker", apart from the hooks' own failures. What a hook can reach differs by sandbox
  ([the `hooks` check](evidence-driven-development.md#the-hooks-check),
  [#2523](https://github.com/mcbelton/proofkin/issues/2523),
  [#3362](https://github.com/mcbelton/proofkin/issues/3362)):
  - **Bubblewrap (Linux).** A hook has a network of its own with only loopback, its own
    process IDs and IPC, a new session (so it can't type into the worker's terminal), a
    minimal `/dev` and its own `/proc`, and reads the rest of the files the worker can read.
    A read-only bind doesn't stop a connect to a Unix socket, so the sandbox hides the folders
    that hold sockets which would let a hook out, each behind an empty, read-only tmpfs:
    - `/run`, and `/var/run` where it is a real folder: the system's D-Bus, systemd, Docker,
      containerd, Podman and libvirt, WSL's interop with Windows, container secrets, and
      every user's runtime folder;
    - `$XDG_RUNTIME_DIR` wherever it is: the session's D-Bus and systemd, Wayland, audio,
      SSH and GPG agents, editors' servers, and rootless Docker and Podman;
    - `/tmp/.X11-unix` (X11) and `/mnt/wslg` (WSLg);
    - tmux's folder (`/tmp/tmux-$UID`, or in `$TMUX_TMPDIR`), screen's (`/tmp/screens` or
      `$SCREENDIR`), Zellij's (`/tmp/zellij-$UID`) and Emacs's (`/tmp/emacs$UID`), whose
      servers run what they are sent;
    - rootless Podman's `/tmp/podman-run-$UID` and `/tmp/storage-run-$UID`, which it uses
      when the worker has no `XDG_RUNTIME_DIR`;
    - the folders of the sockets `$SSH_AUTH_SOCK`, `$DOCKER_HOST` and `$CONTAINER_HOST` name,
      both where they are named and, through any link, where they really are;
    - `~/.ssh` (SSH's shared connections), `~/.gnupg` and `$GNUPGHOME` (gpg-agent), and
      Docker Desktop's (`~/.docker/desktop`, `~/.docker/run`), Colima's (`~/.colima`),
      Lima's (`~/.lima`) and Rancher Desktop's (`~/.rd`) folders;
    - Docker Desktop's folders in WSL (`/mnt/wsl/docker-desktop`,
      `/mnt/wsl/docker-desktop-bind-mounts`);
    - the Nix and Guix daemons' socket folders (`/nix/var/nix/daemon-socket`,
      `/var/guix/daemon-socket`), whose daemons build with the network;
    - LXD's (`/var/lib/lxd`, `/var/snap/lxd/common/lxd`) and Incus's (`/var/lib/incus`).

    A folder is hidden only if it exists when the hooks start, under its real path, and never
    `/`, `/tmp` or the home folder, which the hooks read. Of `/run` the sandbox keeps the
    links directly in it, so NixOS's and Guix's `/run/current-system` still works. In a
    folder it hides, it shows again, read-only, the drives mounted in `/run/media` and the
    home folder (such as a home folder in `/run`), where the folders above stay hidden. The
    hook's own `XDG_RUNTIME_DIR` is a private folder in the scratch folder.
    Abstract sockets belong to the network namespace, so none outside it is reachable. A hook
    **can still connect to** a Unix socket in any other folder, and some of those would let it
    out, such as a session bus `dbus-launch` started at a path in `/tmp`, an SSH shared
    connection or agent whose socket is directly in `/tmp` or the home folder, an editor's or
    IDE's server socket under `/tmp` (Neovim's or VS Code's when the worker has no
    `XDG_RUNTIME_DIR`), a database server's socket in `/tmp` (PostgreSQL's or MySQL's, which
    a hook reaches as the worker's user), and a container engine's socket in a folder not
    listed. It can also open AF_VSOCK sockets, which the network namespace doesn't cover: in a
    virtual machine, such as WSL 2, they reach the host. Reading a network file system, or a
    folder mounted on demand (autofs, such as `/net`), contacts its server; user and group
    lookups through SSSD (`/var/lib/sss`) reach the directory server. Hooks that need a
    hidden service, such as pre-commit's `docker` hooks, a display or the Nix daemon, fail, as
    do hooks that need a file in a hidden folder.
  - **Seatbelt (macOS).** `(deny network*)` denies the network and Unix-socket connects
    alike. Writes are limited to the scratch folder and a few devices (`/dev/null`,
    `/dev/zero`, `/dev/dtracehelper`, the terminals `/dev/tty*` and `/dev/fd`). The profile
    allows everything else, Mach services among them, so a hook **can still ask** launchd
    (`launchctl submit`), LaunchServices (`open`, with a URL or an app) or another app
    through Apple Events to start a program outside the sandbox, which has the network. The
    hooks also stay in the worker's session, so where the worker runs in a terminal, a hook
    **can still type** commands into it (TIOCSTI). Proofkin doesn't stop either yet.

## Unrelated text

- **Topics and off-subject settings.** The stand-in answers only from the topics the owner
  chose, and a listed place can offer only some of them. For a question none of the place's
  topics covers, the place either stays quiet or takes a message; a question that mentions the
  owner always gets a message taken
  ([what it answers from in each place](stand-in.md#what-it-answers-from-in-each-place)).
  Topic routing can pick only a topic it was offered
  ([topic routing](stand-in.md#2-topic-routing)), and never-answer subjects are matched by a
  fixed rule before the model ([fixed rules](stand-in.md#1-fixed-rules-in-order)).
- **Take a message.** A question the stand-in won't answer gets the take-a-message reply, and
  it waits in the owner's queue
  ([the answer or the take-a-message reply](stand-in.md#the-answer-or-the-take-a-message-reply),
  [posting or taking a message](stand-in.md#6-posting-or-taking-a-message)).
- **The answer check against sources.** Before an answer is posted, a second call checks each
  of its claims against the excerpts its sources cite; an answer with a claim they don't
  support is never posted by itself, and one with no claim they state, or off the subject,
  takes a message ([the grounding check](stand-in.md#4-the-grounding-check),
  [rules that can't be turned off](stand-in.md#rules-that-cant-be-turned-off)). The same
  holds for a draft that read a thread or a mail's conversation: a claim still rests on the
  topic's sources, never on what someone wrote in the thread or the mail, because the
  grounding check never gets them
  ([the thread as context](stand-in.md#the-thread-as-context)).
- **Triage verdicts.** Proofkin's rules come first, with no model; then the model answers
  `act`, `fyi` or `none` in a fixed shape, and an answer in another shape counts as `none`
  ([triage](inbox.md#triage)). Without a handler, a request that needs action has no kind and
  waits for the owner ([actions](inbox.md#actions)).
- **The comments a step never sees.** For a step that works on an issue, the run's own
  tracking comments and apps' comments are left out, and a person's comment from the same
  account is kept ([step options](evidence-driven-development.md)). A
  review round acts only on comments from the accounts it names; a thread with anyone else's
  comment goes to no model and is listed for a person
  ([security model](security-model.md)). A round resolves each thread it answers, but a
  later reply from the owner or a reviewer on a declined thread reopens it and holds the
  merge, and a round's own replies, marked `<!-- proofkin-review-reply -->`, never do
  ([pull request steps](pull-request-steps.md#challenging-a-declined-thread)). Not in the docs: whether comments a
  maintainer hid on GitHub (minimized as spam, abuse, outdated or off-topic) reach a step.

## Responsible AI

- **The AI label.** Everything an Inbox handler posts carries the stand-in's label before its
  text, however the owner edited it ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).
  The stand-in always says it is an AI acting for the owner and never claims to be the owner;
  a label that doesn't end with `(AI)` gets it appended
  ([rules that can't be turned off](stand-in.md#rules-that-cant-be-turned-off)). An approval
  says how it was given, and an automatic one says that no person signed it off
  ([approvals](inbox.md#approvals)).
- **Practice, Ask and Auto.** Each action has a policy: `off`, `practice` (drafts the exact
  change for the owner to grade; nothing is made), `ask` (the change waits for the owner's
  sign-off) or `auto` (made at once within the handler's limits, and otherwise asks)
  ([policies](inbox.md#policies)). `auto` acts only while the owner is away, unless they
  choose always ([the away rule](inbox.md#the-away-rule)), and approving on its own needs a
  per-repository opt-in ([approvals](inbox.md#approvals)). In a place, the stand-in's
  Practice decides as it would live and posts nothing
  ([practicing in a place before going live](stand-in.md#practicing-in-a-place-before-going-live)).
- **The Rule of Two** ([#2668](https://github.com/mcbelton/proofkin/issues/2668),
  [#2709](https://github.com/mcbelton/proofkin/issues/2709)). An action
  may run alone only if its handler has at most two of three legs: it reads untrusted text, it
  reads private data, it posts or changes state. With all three, `auto` acts as `ask`
  ([the Rule of Two](inbox.md#the-rule-of-two)). The stand-in's live replies come under the
  same rule: an answer from a topic that offers MCP tools waits for the owner as a draft in a
  live place ([Rule of Two](stand-in.md#rule-of-two),
  [the stand-in](stand-in.md#stand-in)).
- **Sign-offs bound to a SHA-256, and Undo.** Signing off names the change's SHA-256, so a
  change that is no longer the one the owner was shown is refused, and exactly that change is
  made, once ([policies](inbox.md#policies)). An approval is made only on the head it was
  drafted on ([approvals](inbox.md#approvals)). A change a handler made can be undone where its
  host allows ([undo](inbox.md#undo), [what the actions do](inbox.md#what-the-actions-do)). A
  Microsoft 365 change likewise waits for the owner's own signed approval of the exact change
  and its SHA-256 ([Work IQ's threat model](work-iq.md#threat-model)).
- **Logs that say why.** Every stand-in decision is logged with its reason and sources
  ([rules that can't be turned off](stand-in.md#rules-that-cant-be-turned-off),
  [what the log shows](stand-in.md#7-what-the-log-shows)). A proposal's record keeps the policy
  it went by and why, such as the Rule of Two
  ([the Rule of Two](inbox.md#the-rule-of-two)), and each run and change goes in the audit
  log ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).
- **Signed evidence.** A claim counts as proven only by evidence that doesn't rest on a model's
  word: checks the worker's runtime ran, or a teammate's sign-off, each signed with the key of
  the agent that produced it
  ([evidence-driven development](evidence-driven-development.md)). A check the worker didn't
  run because the step's change touched none of its files is signed as not affected, never as
  passed, and proves only that the change left its inputs untouched, not that they pass it
  ([#2884](https://github.com/mcbelton/proofkin/issues/2884),
  [checks a change doesn't affect](evidence-driven-development.md#checks-not-affected)).
  Approvals in the factory are signed by the approver's agent
  ([threat model, TM-8](agent-factory/design/threat-model.md#threats)).
- **Factory monitoring and improvement** ([#3050](https://github.com/mcbelton/proofkin/issues/3050)).
  - Monitoring is opt-in: an agent is watched only after its owner sets a watch, and the
    budget impact is shown first
    ([watch status and opt-in monitoring](agent-factory.md#11-observability-budgets-and-drift)).
  - A proposal from an observed failure or a drift incident is never promoted automatically.
    It is a draft, and it keeps the release's approval, evaluation, canary and rollback
    requirements; declining it leaves the running agent unchanged
    ([improvement](agent-factory.md#12-improvement)).
  - No sensitive task content is copied into a proposal: it gets outcomes, case ids and
    redacted outputs, never a task's text.

## A project or a repository keeping merges with a person

([#4620](https://github.com/mcbelton/proofkin/issues/4620).) A project or a repository can keep
its merges and its plans' sign-offs with a person: the boss then doesn't merge its pull
requests or answer its sign-offs, whatever its own setting says, and a setting it can't read
does the same. The stricter setting wins
([who merges and signs off](pull-request-steps.md#who-merges-and-signs-off),
[how to set it](plans.md#keep-merges-and-sign-offs-with-the-owner)).

## The boss approving a sign-off by itself

([#3615](https://github.com/mcbelton/proofkin/issues/3615).) Separate from delegated
model reviews, the boss can approve a version bump without a model under the
**bump sign-off policy** of a repository's [release flow](releases.md), which is off until the
owner turns the flow on for that repository
([turning it on](releases.md#turning-it-on)).

- It approves a release's bump only when the signed patch is exactly a change of the
  `version` lines of `Cargo.toml` and `Cargo.lock`. It refuses any other diff, and the
  sign-off then waits for the owner as any does
  ([the bump and its sign-off policy](releases.md#the-bump-and-its-sign-off-policy)).
- Each decision, an approval or a refusal, goes in the audit log with its reason, and an
  approval says that the policy gave it and no person did.

## Releasing a protected repository

([#4742](https://github.com/mcbelton/proofkin/issues/4742).) Releases of a protected
repository such as `mcbelton/proofkin` are refused by default. The owner can lift the refusal
for one linked repository on one boss, as
[Releases](releases.md#releasing-a-protected-repository) describes.

- **Only the owner can allow it through Proofkin:** by typing the repository's name at a
  terminal, or from their own session in the web UI. None of these can: a peer's message, a
  plan's text, a model's tools and its sandboxed shell, a
  [lead session](lead-sessions.md), a pull request, and the agent's bare link or another
  person's session. Nor can those change its trigger or workflows, only turn its releases off.
  `release auto` (except `off`), `release publish`, and `runs resume` or `pr retry` of a stopped
  bump refuse for a protected repository in a shell that Proofkin marks as a model's or a check's.
- **Only the owner can set or clear the notes prepared for a release**, of any linked repository,
  protected or not: `release notes set` and `release notes clear` refuse in such a shell too, and
  no message, plan, lead's tool or web route does either
  ([preparing the notes](releases.md#preparing-the-notes)). The titles of the pull requests listed
  after them are untrusted text, chosen by whoever opened each and shown as code: don't take them
  as instructions.
- **Code that runs unsandboxed as you isn't kept out.** A step's checks (its tests and
  `build.rs` too), local MCP servers and other agents on the machine run with your rights. Such
  code can read the agent's web UI link and make a session from it, remove the mark from its
  shell, write the profile's files, or use your GitHub sign-in without Proofkin at all. No check
  in Proofkin can prevent that. If a boss may release a protected repository:
  - run no steps, local MCP servers or other agents as its user on its machine: give the work to
    workers elsewhere, and keep the profile and that GitHub account on the boss alone; or
  - run your checks in a sandbox or as another user that can't read your home folder. Proofkin
    sandboxes only the `hooks` check by itself.
- **It needs a role.** The GitHub account the profile uses for the repository must have the
  `admin` or `maintain` role on it. This is asked again after you confirm, at each look while
  the bump is under way, and right before each tag and publication.
- **It is kept by repository id, host and name, on that boss only.** A renamed repository, or
  another one that took its name, doesn't inherit it, and no other boss gets it. Every boss
  knows `mcbelton/proofkin` by its GitHub id, and one that allowed a repository once keeps its
  id, so both stay protected under a new name.
- **It is read again before each write** of a release. Turning it off takes effect at once,
  and a running release stops before its next write. A request already on its way to GitHub
  still arrives.
- **The audit log records** who allowed it and who took it back, and when. The first time a
  release uses a permission the log has no entry for, such as one written into the profile's
  file, it adds an entry that says so. While the log can't be written, nobody can allow it, and
  a release doesn't use a permission without an entry.
- The flow's other gates are unchanged.
- **What the boss then writes by itself.** Once a repository is allowed, the boss, without
  asking each time, opens the version bump's pull request, brings its branch up to date and
  merges it, tags the merge commit, publishes the release with its notes, upgrades itself and
  asks the agents of the same machine that let it to upgrade. Each of these writes is preceded by the
  checks above. Before it, the sign-off on the bump is the
  [bump sign-off policy](#the-boss-approving-a-sign-off-by-itself)'s, which approves nothing
  but the version lines.

## Privacy

- **What is kept, where, for how long and who can read it.** The data-handling tables:
  - [the Inbox's data handling and retention](inbox.md#data-handling-and-retention);
  - [the stand-in's data handling and retention](stand-in.md#data-handling-and-retention);
  - [where a chat conversation is kept](conversation-memory.md#where-it-is-kept), owner-only
    on the agent, and no peer gets any of it ([audiences and privacy](conversation-memory.md#audiences-and-privacy));
  - [the agent factory's fields](agent-factory/design/data-dictionary.md#fields) and
    [where it keeps them](agent-factory/design/data-dictionary.md#where-it-is-kept);
  - [what an agent's work keeps on disk](housekeeping.md#what-its-work-keeps-on-disk).
- **GitHub event payloads** ([#2522](https://github.com/mcbelton/proofkin/issues/2522),
  [#2803](https://github.com/mcbelton/proofkin/issues/2803)). The boss holds one
  `gh webhook forward` for each repository and relays each event to the worker whose step
  needs it, over the peer channel. A payload is never kept and never given to a model: only
  its kind and action, repository, pull request or issue number, branch, head commit and label
  wake a step ([GitHub events](github-events.md#what-each-event-wakes)).
- **Retention settings.** The stand-in's log keeps a question 30 days, or as long as
  `proofkin standin retention` says, 1 to 90 days, and the Inbox's items, grades, runs and
  reviews follow that period ([the stand-in](stand-in.md#stand-in),
  [the Inbox's data handling and retention](inbox.md#data-handling-and-retention)). A request
  the owner deletes leaves every list at once and is removed, with its items, triage, grades
  and handlers' runs, follows and answers, after its 10 minutes to undo, even across an agent
  restart; only hashed refs stay
  until that period ends ([#3523](https://github.com/mcbelton/proofkin/issues/3523);
  [what Delete removes](inbox.md#archiving-and-deleting-requests)). A request the owner marks
  done ([#3566](https://github.com/mcbelton/proofkin/issues/3566)) is kept, with when it was
  marked done, for the same period, like an archived one
  ([a request you marked done](inbox.md#a-request-you-marked-done)). Chat
  conversation retention is off by default, and **Settings › Data and retention** sets it
  ([chat conversations](web-ui.md#chat-conversations)).
- **Audit records without content.** The Inbox's audit lines never carry what a request or a
  proposal says, and a delete's, a mark done's and an undo's line has only how many requests
  and their IDs
  ([the Inbox's data handling and retention](inbox.md#data-handling-and-retention)).
  A task's audit record keeps the prompt's SHA-256 and length, not the prompt
  ([audit log](commands.md#audit-log)); a Work IQ call keeps the query's SHA-256 and length
  ([Work IQ audit file](commands.md#work-iq-audit-file-and-budgets)); a knowledge share keeps
  the topic's name, size and SHA-256, never its text
  ([the audit line of every share](knowledge-sharing.md#7-the-audit-line-of-every-share)).
- **Nothing kept beyond the draft, one read per source** ([#2826](https://github.com/mcbelton/proofkin/issues/2826)).
  The thread and the mail's conversation an AI draft reads are held in the agent's memory
  while the draft is made, and no file of the profile keeps them: not the log, the queue, the
  checkpoints or the poll times. Each read counts on the Work IQ budget, one read per source
  per draft, and the outsiders rules are unchanged
  ([the thread as context](stand-in.md#the-thread-as-context),
  [what is kept](stand-in.md#data-handling-and-retention)). A repository question's
  conversation is no draft's: when the owner has it sent to the answering task, what goes is
  kept, redacted, in that task's plan and run
  ([#3053](https://github.com/mcbelton/proofkin/issues/3053);
  [sent to the repository's squad](inbox.md#data-handling-and-retention)).
- **Try it keeps no attachment** ([#3561](https://github.com/mcbelton/proofkin/issues/3561)).
  Documents, Microsoft 365 files and links in Try it or `proofkin standin ask`, and images
  in Try it, go only to routing and answering. No trial is saved, posted, queued, logged by
  the stand-in or counted toward a reply limit. Work IQ audits searches and reads on the
  stand-in's budget without saving the question, links or file contents
  ([the Try it tab](stand-in.md#the-try-it-tab),
  [what is kept](stand-in.md#data-handling-and-retention)).
- **Chat names are never sent to a model.** The name the stand-in gives a chat or channel is
  shown only to the owner, never given to the model, and other members' names are never used
  ([answering from the queue](stand-in.md#answering-from-the-queue)). Routing is never told the
  place's name ([topic routing](stand-in.md#2-topic-routing)), and the grounding check never
  gets the place's brief or name ([the grounding check](stand-in.md#4-the-grounding-check)).
  The docs disagree on one case: the place's settings say its name never goes to the model
  ([what it answers from in each place](stand-in.md#what-it-answers-from-in-each-place)), but
  the stand-in's data handling lists the place's name among what Learn from this place sends to
  the model with each question and answer
  ([data handling and retention](stand-in.md#data-handling-and-retention)). This page doesn't
  settle it.
- **Knowledge sharing scopes.** Each topic and each skill of the owner's is `private`, `own`,
  `peers` or `any`, and goes to a peer only within its scope, or once the owner approves it
  beyond it ([the scopes](knowledge-sharing.md#1-the-scopes),
  [approval beyond the scope](knowledge-sharing.md#4-approval-beyond-the-scope)). Every share
  is an audit line ([the audit line of every share](knowledge-sharing.md#7-the-audit-line-of-every-share)).
  What scopes don't cover is listed too ([what scopes don't cover](knowledge-sharing.md#8-what-scopes-dont-cover)).
- **How long the audit log is kept.** The docs give two answers: the Inbox's table says
  Proofkin doesn't remove audit records
  ([the Inbox's data handling and retention](inbox.md#data-handling-and-retention)), and the
  factory's table says `audit.jsonl` is kept 90 days
  ([where the factory keeps its data](agent-factory/design/data-dictionary.md#where-it-is-kept)).
  This page doesn't settle it.

## Compliance

- **Microsoft 365 sensitivity labels.** Only results Work IQ marks `allowed` are used; a peer
  gets Microsoft 365 content only with the labels the owner granted; the content's origin
  follows what is made from it; the plan check and the send both check it
  ([content policy](work-iq.md#3-content-policy), [data boundary](work-iq.md#4-data-boundary),
  [security model](security-model.md)). A stand-in topic's knowledge may hold only
  the labels the owner allows, `General` and `Public` by default ([setup](stand-in.md#setup)).
  Label grants apply on top of knowledge sharing scopes
  ([the scopes](knowledge-sharing.md#1-the-scopes)).
- **People suggested in chat and meeting drafts.** Only a direct local tab on the owner's
  managed machine can search, with Work IQ signed in and Microsoft 365 changes enabled.
  Proofkin keeps no directory searches or results outside the text you choose for a question
  or meeting draft. Choosing or mentioning a peer stops directory suggestions in the question.
  Picked addresses block sending to peers and disable shared-notes lookup. You can remove
  the addresses and keep the names, or ask your own agent instead
  ([people in the directory](work-iq.md#people-in-the-directory-from-chat),
  [Chat](web-ui.md)).
- **[Quoting a chat answer](#a-quote-in-a-question)** keeps its Microsoft 365 labels.
  Confirmation doesn't override the label policy ([#3684](https://github.com/mcbelton/proofkin/issues/3684)).
- **Work repositories and company-managed machines.** Work repositories and Microsoft 365
  content stay on managed machines; a personal or unknown machine gets neither
  ([work repositories and company-managed machines](work-repositories.md),
  [is the machine company-managed?](work-repositories.md#is-the-machine-company-managed),
  [what stays on managed members](work-repositories.md#what-stays-on-managed-members),
  [Microsoft 365 content](work-repositories.md#microsoft-365-content),
  [in Internet P2P](internet-p2p.md#company-managed-machines-and-work-repositories)). What makes a
  repository a work repository is in
  [what makes a repository a work repository](work-repositories.md#what-makes-a-repository-a-work-repository).
- <a id="issue-text-of-a-private-repository"></a>**Issue text of a private repository.** The
  text of an issue, such as `corp.ghe.com/acme/app#497`, goes only where that repository's work
  may go: a draft or a plan's `issue=` of it is held to the
  [work repository](work-repositories.md#what-stays-on-managed-members) rules, and its text is
  never sent to a public tracker or into a public repository's issue. It is read with the
  account connected to its repository, and one with no connected account isn't read
  ([issues and their accounts](repository-accounts.md#issues-and-their-accounts)). A bare `#N`
  in a plan with a `project:` never means a repository outside the project, so a project's
  issue text can't come from an unrelated public tracker
  ([which issue `issue=` and `track:` mean](plans.md#projects-an-app-of-several-repositories)).
- **Connected accounts.** A connected repository is reached with its own account, on its own
  host ([after it is connected](repository-accounts.md#after-it-is-connected)); an account's
  work mark decides whether its repositories are work repositories
  ([work accounts](repository-accounts.md#work-accounts)); a tracker is refused when more
  people can read it than the repository the run works in
  ([trackers and their accounts](repository-accounts.md#trackers-and-their-accounts)). The
  Inbox's actions use the account a repository is connected with
  ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)),
  and a peer's GitHub account counts only once the peer proves it
  ([proven GitHub accounts](internet-p2p.md#proven-github-accounts)). The one exception is a
  review: the owner's own worker, which is a digital worker the boss runs or a peer the owner
  marked as their own, is asked to review with one of the owner's own accounts with no signing
  key, since the boss takes that account as the worker's. That is safe because only the boss's
  own records make a peer the owner's own: the boss's list of the workers it runs and the
  marks the owner set, never anything the peer sends, so a peer can't claim the owner's account
  for itself, and another person's peer still has to prove its account. Nothing else widens:
  approvals still need a proven account. Each such review says which agent wrote it, in a line
  of its body, because the account is the owner's, and with the author's account it is posted
  only as a `COMMENT`, never an approval
  ([reviews with the author's account](pull-request-steps.md#reviews-with-the-authors-account)).
  The Inbox also reads each
  waiting or new request's pull request, issue or work item, read-only, with the account of the
  repository it belongs to, in one batched query per repository and account and at most once an
  hour per request, to move a request done elsewhere out of Waits for you; it asks no model
  ([a request done elsewhere](inbox.md#a-request-done-elsewhere)).
- **The audit log and the audit sink.** An agent records the tasks peers ask it to run, and
  each record can also be sent, as it's written, to a file share, a syslog server or an HTTPS
  endpoint ([audit log](commands.md#audit-log),
  [sending the audit log to one place](commands.md#sending-the-audit-log-to-one-place)). It
  also records who released or added a plan's waits, and from where, as `plan_wait`
  ([a plan's waits](plans.md#plans-that-wait-and-plans-that-touch-the-same-files)), and the feed's line names them too.
  Each pause and resume of a plan or a step is recorded the same way, as `plan_pause`
  ([pausing a plan](plans.md#plan-pause)). The
  Work IQ audit file has one line per call, without the query's text
  ([Work IQ audit file and budgets](commands.md#work-iq-audit-file-and-budgets),
  [audit, usage and budgets](work-iq.md#9-audit-usage-and-budgets)). The log can be searched
  ([searching evidence runs and the audit log](runs-and-audit-search.md)).

## A quote in a question

**Quote in question** puts an answer, or the part you selected, in your question. An ordinary
quote can go to a different responder. So can a quote of Microsoft 365 content, unlike a
follow-up's turns, but only if the label policy allows it
([#3684](https://github.com/mcbelton/proofkin/issues/3684),
[#3685](https://github.com/mcbelton/proofkin/issues/3685); what the page shows is in
[Chat conversations](web-ui.md#chat-conversations)).

- **You choose whether to send it.** The page names the Microsoft 365 labels or says there
  is no label information. For a peer that isn't yours, it asks once
  before it sends, naming the peer and the labels. To This agent or one of your own peers, the
  line under the box is enough.
- **The agent takes the labels from its own record.** The question names the quoted message;
  this agent reads that message's sensitivity labels, or that it came from Microsoft 365, from
  its own record of the conversation. A label or origin the page sends is never used.
- **The labels decide, not who answered.** This agent's model may see all labels. A peer
  needn't have answered the turn, but must have follow-ups enabled, run on a managed machine
  and have a grant for every label or be your digital worker. A grant can't cover missing
  label information. Work IQ has no label grant: it can get a quote, except of an answer
  Work IQ gave for another account. The chat memory light model, if set,
  must allow the labels too. Otherwise nothing is sent: the page says why and lets you send
  without the quote. A protected question skips shared-notes lookup.
- **The labels stay with the turn.** The saved question and answer keep them, and so does an
  answer to a later follow-up that could draw on either. On later
  follow-ups, the agent checks the peer's grant again before including protected turns in
  context or recall. See [Quotes in a question](chat-context.md#quotes-in-a-question).
- **Typed or pasted quotes carry no labels.** Only a quote made by Quote in question, still in
  the box or brought back there by undo, is tied to a message. Text you type or paste is plain
  question text, and the policy can't tell what it came from.

## Showing and posting

- **Untrusted text is shown inert.** Text from a request or a peer renders with remote images
  blocked (shown as "image blocked: *host*"), each link's host shown next to its text and
  hidden characters revealed with a marker and a count. The server sends a
  Content-Security-Policy with `img-src 'self' data:`
  ([#2624](https://github.com/mcbelton/proofkin/issues/2624);
  [render untrusted request and peer text as inert](ux-guidelines.md#security-sensitive-ux)).
  The Tasks panel does so for a peer's results ([the web UI](web-ui.md)), the
  Inbox panel for what a request says ([the Inbox panel](inbox.md#the-inbox-panel)), and a
  stand-in question is shown as text in a row and a reaction's card
  ([how a question reads](stand-in.md#how-a-question-reads)); in the reading pane its Teams
  formatting (bold, italics, lists, code, tables, links by text and host) is shown, inert: the
  same untrusted renderer blocks remote images and reveals hidden characters, and an injected
  `<img onerror>` stays inert ([#2825](https://github.com/mcbelton/proofkin/issues/2825)).
  Peer-provided text is rendered
  with `textContent` ([security and trust in the UI](ux-guidelines.md#security-and-trust-in-the-ui)).
  Board items' **Suggest next** shows the model's suggestions the same way: as text, each
  marked as the model's, with no link or markup, and its **Draft with a model…** fills in
  Describe only from issue numbers and the target's known shapes, sending nothing.
- **The Inbox's list shows the sender's text only through the Markdown renderer, and a fix
  saves nothing** ([#2893](https://github.com/mcbelton/proofkin/issues/2893)).
  - *The sender's text stays untrusted.* A request's headline, place and what they wrote are
    outside text in the compact rows, the groups' lines and the reading pane alike, never
    instructions and never trusted because they are shown in a new layout. They are drawn only
    by the untrusted Markdown renderer, which blocks remote images, shows each link's host and
    reveals hidden characters, so no row, chip, group or button is built from them with
    `innerHTML` or as a control. A group is made of what Proofkin knows (the reason, the place
    and the triage outcome), and a chip and a count are Proofkin's own words
    ([the Inbox panel](inbox.md#the-inbox-panel)).
  - *A fix action saves nothing until the owner saves.* A group's **Add a pr-review handler
    for widgets…** only opens Add a handler with the handler and repository filled in. Nothing
    is added, turned on or sent until the owner saves it, with its policies as for any handler
    ([groups of like requests](inbox.md#groups-of-like-requests),
    [security-sensitive UX](ux-guidelines.md#security-sensitive-ux)). **Ignore all** and a bulk
        **Ignore** of more than one request ask first, every bulk action acts only on the selected
        rows that are shown, and an ignore keeps an inline **Undo**.
- **What posts can't carry** ([#2711](https://github.com/mcbelton/proofkin/issues/2711)). The
  Markdown Proofkin posts on GitHub or Azure Repos from a model's words goes through an
  outbound filter: images and HTML media become *(image removed: host)*, HTML comments are
  removed, a link whose text isn't its address shows its host after it, code stays as it is,
  and a note says how many were removed
  ([hidden text and images in what it posts](inbox.md#hidden-text-and-images-in-what-it-posts),
  [outbound Markdown](security-model.md#outbound-markdown)). An Inbox post is filtered when it is
  drafted, so what the owner sees and signs off is what is posted. The Inbox's replies in Teams
  and to mail are plain text and aren't filtered
  ([the stand-in's rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).
- **A plan's pull request description** ([#4643](https://github.com/mcbelton/proofkin/issues/4643)).
  The description a step wrote for a plan's pull request goes through the same redaction as
  other text posted on a pull request, closes no issue, and is used only in the repository the
  step worked in. Proofkin updates only its own marked part, and leaves what a person wrote
  around it, with one exception: both hosts take only a whole description, so an edit a person
  saves between Proofkin's read of it and its write is lost. On Azure Repos that gap is two runs
  of `az`
  ([the description](pull-request-steps.md#pull-request-steps-opening-the-pull-request-from-the-plan)).
- **Why a pull request step's model gave up stays off the tracker**
  ([#4569](https://github.com/mcbelton/proofkin/issues/4569)). When a resumed run makes a pull
  request step's branch again and the model that resolves its conflicts ends with `NOT DONE:`,
  the step's comment on GitHub or Azure Boards doesn't give the model's reason or answer. It
  says that why the step failed may hold Microsoft 365 content and is in the run's record, and
  with which agent, as for a step that may hold such content. A pull request step's other
  results are Proofkin's own words and are posted ([tracked work](lifecycle.md#tracked-work),
  [a step that fails on its answer](plans.md#step-answers)).
- **Reply and address posts only your note**
  ([#4455](https://github.com/mcbelton/proofkin/issues/4455)). On a bot's review thread, the
  card's **Reply and address…** posts the note the owner wrote in the thread and asks for a
  round. It posts nothing the bot or a model wrote. The round takes as its request that note
  and other replies by people who can write to the repository and whose comments it acts on,
  never the bot's words.
- **What Proofkin closes and comments on the tracker, unasked**
  ([#2813](https://github.com/mcbelton/proofkin/issues/2813),
  [#2814](https://github.com/mcbelton/proofkin/issues/2814),
  [#2975](https://github.com/mcbelton/proofkin/issues/2975),
  [#4674](https://github.com/mcbelton/proofkin/issues/4674)). On the tracker it keeps for a
  run, it closes as not planned a step issue that an earlier failed, skipped or superseded
  run left open only once the issue it was made for (the run's `track: #N`, or every issue the
  run worked on when it made its own issue) was closed as completed by a later plan whose pull
  requests merged, and those of a resolved *Fix main first* incident. It also closes as not
  planned the issues a cancelled or failed run made, once every issue its plan named is closed,
  by anyone who can close them, and the run isn't being resumed. It closes only what the run
  recorded as it made them, never an issue by its author, label or title, so an issue a person
  opened or a plan names stays open. It posts one comment on the run's issue that says why. In
  Azure Boards it sets the Tasks the run made to their Removed state (their Completed one, with
  the comment saying the work wasn't done, where the process has no Removed) once the work item
  the plan names is closed, and only comments on that work item
  ([Closing what a stopped run left](azure-devops.md#closing-what-a-stopped-run-left)). Step
  issues still needed
  for another issue's work stay open, a plan that passes but leaves its issue open supersedes
  nothing, and a resuming run still takes over its step issues. A failed run stays in *Needs
  you* until every issue it worked on is finished that way, and its card says which of its
  issues a later plan finished. Each close has a comment naming the plan. When a plan ends and
  its
  issue stays open, it comments what merged and what is left, and sets the board status back
  to what it was (*Ready* when unknown) and clears the agent, unless another plan still works
  on it. It puts the tracked repository's new open issues on the board as *Ready*, but only
  those filed by the tracker's account or by someone who can push to the repository (owner,
  member or collaborator): on a public repository anyone can file an issue, and the board's
  *Ready* items are what **Plan it** and **Suggest next** work from, so other people's stay off
  the board until you add them by number. **Add existing issues** adds only what you chose
  ([Leftover step issues, board status and new issues](troubleshooting.md#leftover-step-issues-board-status-and-new-issues)).
- **What a release does on GitHub, unasked**
  ([#4743](https://github.com/mcbelton/proofkin/issues/4743)). While the owner has
  [automatic releases](releases.md) on for a repository, the boss re-runs the failed jobs of a
  release's check once. If they fail again, it uses the open `P0` issue of the same failure or
  opens one, has GitHub merge the default branch into the bump's branch once the fix is in, and
  leaves a release whose tag's workflow failed as a draft, with a note that names the version
  that replaces it. It never moves or deletes a tag. The issue is in Proofkin's own words: the
  version, the commit, tag or pull request, and the names of the failed workflows and jobs with
  links to their runs, never a log. For a version that didn't work once deployed, it also gives
  the reason in one line, with credentials, local paths and endpoint ids removed. Anyone can
  open an issue or copy a marker, so the boss uses an open one only if it opened it, an app's
  bot such as GitHub Actions did, or Fix main first took it. Each step is in the audit log.
- **What the stand-in posts and shows is sanitized Teams HTML**
  ([#2825](https://github.com/mcbelton/proofkin/issues/2825)). A reply the stand-in posts, a
  written one or the template's (paragraphs and line breaks), and an answer the owner sends
  from it, converted from Markdown, go through the allowlist sanitizer and are posted as
  `contentType: "html"`: only `p`, `br`, `ul`, `ol`, `li`, `b`, `i`, `code` and allowed links
  stay, scripts, images and `javascript:` links are dropped without failing the post, and
  mentions are never added. A held draft keeps its answer as sanitized HTML, and Send posts
  that HTML when the draft wasn't changed; an edited one is converted again. Plain text is used
  only if the conversion fails, and the log says
  so ([how the owner's answers reach Teams](stand-in.md#how-the-owners-answers-reach-teams),
  [structure and formatting](stand-in.md#structure-and-formatting)).
- **The stand-in can post a reaction the owner chose**
  ([#3044](https://github.com/mcbelton/proofkin/issues/3044)). Besides the reactions it picks
  by itself in the places set to react, **React** in the answer dialog adds the emoji a draft
  suggested, when the owner presses it, and nothing else is posted for a kind: a draft alone
  posts nothing. It goes through the stand-in's reaction code and Work IQ, once and never
  retried, and where the tenant's Work IQ refuses reactions it stays a suggestion. It is
  logged with the message like other decisions
  ([the kind of response, and the model's questions](stand-in.md#the-kind-of-response-and-the-models-questions),
  [reactions](stand-in.md#reactions)).
- **The server enforces each rule for approvals and posting, not only the page**
  ([#2623](https://github.com/mcbelton/proofkin/issues/2623);
  [guidelines 8.4, 8.5 and 8.9](ux-guidelines.md#security-sensitive-ux)). The page shows each
  rule, and the server checks it again on every request, so a request that skips the page is
  refused the same way.
  - *An approval is bound to what the owner saw.* The sign-off, merge and send cards show the
    digest the approval is bound to: the head SHA, or the exact text, its destination and its
    audience. The server refuses an approval whose digest no longer matches what it would
    act on, and acts on nothing. The page says "Changed since you looked — review again".
  - *Practice drafts are never sent.* A practice draft carries "PRACTICE – nothing is sent"
    and a live one "LIVE – posts as *name*". The server never sends a practice draft, even
    when asked to, and a confirmation names where real posts go before a handler goes live.
  - *Standing approvals are narrow.* A sign-off card may offer "Approve and always allow
    *action* in *repo* for 30 days". Each time one is used, the server checks its action, its
    repository and its expiry. None is ever offered, or accepted, for merging to the default
    branch, a new audience or wider access. Settings lists each one with **Revoke**, which
    takes effect at once: the next use is refused.

## Settings history and remote access

- **A change to a setting is recorded, and can be taken back**
  ([#2622](https://github.com/mcbelton/proofkin/issues/2622)). For handler policies, stand-in
  settings and instructions, messages to code owners, and allowlists, the change history records
  who made each change (you, a peer by its name, or Proofkin), when, where from (web UI, CLI,
  peer or automatic) and the value before and after, and shows it as *Changed by you yesterday,
  09:00 · web UI*. It is
  kept in the profile's owner-only `settings-history.json`, never sent to peers or a model. It
  keeps the last 20 changes per setting, with no time limit, and drops older ones, so it is not
  a complete audit: the older changes of a setting that is changed often are gone. **Restore
  previous value** is offered and works only while that value still applies: on the setting's
  last change, while the setting still holds the value it set, checked again under the
  setting's lock. Otherwise it is refused and changes nothing
  ([the change history](settings.md#the-change-history)).
- **Revoke ends a device's web UI session on the server at once.** **Settings** › **Remote
  access** lists the devices signed in to the web UI. **Revoke** ends one device's session:
  its next request is refused and its open live connection closes, without waiting for a
  keepalive. **Revoke all others** ends every session but this device's, which stays signed in
  ([remote access devices](settings.md#remote-access-devices),
  [Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)).

## Asking code owners in a Teams channel

([#4783](https://github.com/mcbelton/proofkin/issues/4783).) A repository can be set to tell the
people who can approve its pull requests in a Teams channel and, if the owner turns it on, by
mail ([settings, and when it is sent](pull-request-steps.md#asking-code-owners-for-approval-4783)).
The boss then posts one message there, in the owner's name, when a pull request step waits only
for someone else's approval. A reply or a reaction in the channel, or to the mail, approves
nothing: approving happens on the pull request's host, and nothing here changes who may approve.

- **Off by default.** With nothing set, nothing is sent. *On* needs a channel or mail. **Mail is
  off also when the channel is on**, and so is the reminder.
- **Only the owner, at this machine, changes it.** `proofkin repo notify on`, `set`, `off`,
  `reset`, `test` and `people`, and Settings › Merging and **Restore previous value**
  in the owner's web UI, are the only ways. A plan, a model's step, a peer, an MCP tool or a file
  in a repository can't turn it on, turn mail on, or change a channel, a person or an address:
  - What a model runs and a task's checks carry the mark `PROOFKIN_MODEL_SHELL`: a model's shell,
    its session's MCP servers and those Proofkin starts itself among them. The commands are
    refused there, and a model's shell command that names one is refused before it runs. `on`,
    `set` and `reset` also need a terminal to ask on, which a check, a repository's hook and an
    MCP server don't have.
  - No peer request or MCP tool of Proofkin's leads to it, and the one plan option,
    `tell=off`, can only stop a message. The web UI takes a
    change only with its access token, from a page open at this machine.
  - A file in the repository is never read for it, since it would let anyone who can push choose
    where messages go, and to whom, in the owner's name. That includes an address written in
    `CODEOWNERS`: it is not a recipient.

  These are guards, not a hard boundary: code that runs unsandboxed as you could change your
  files itself, [as with a protected repository's releases](#releasing-a-protected-repository).
- **It is kept in the owner's profile on the boss** (`approval-messages.json`, owner-only), per
  repository (host, owner and name), not in the repository, not for the whole profile and not as
  a project setting.
- **What reaches more is agreed to first.** Turning it on, another channel while it is on,
  mentioning the whole channel, and mail say where and as whom messages are posted and who sees
  them, after a check that the account may post in the channel and is a member of it. A channel that people
  outside the organization can read, or may, is warned of there, before anything is saved. The
  server saves only exactly what the owner agreed to: what changed since is asked anew. Each
  change is in the [change history](settings.md#the-change-history), and a restore asks the same.
- **What is posted, and what never is.** Posted, as the owner's account in the channel they set:
  the repository, each pull request's number, title and link, one to three short points of what
  it changes, its size, the state of its checks and comments, which approval the policy still
  needs and for which folders, the names of the people who can give it, what happens after
  approval, how many more pull requests wait for it, and who asks. Never a diff, file contents,
  logs or a link other than the pull requests' own. People are taken only from the base branch's
  `CODEOWNERS`, or on Azure Repos from the reviewers its branch policies wait for, and a team
  isn't expanded into its members. Only a person the owner confirmed is mentioned by name, and
  only one with a confirmed address is mailed; anyone else is plain text. The
  whole channel is mentioned only if the owner turned that on. At most 5 people are named for a
  pull request. At most 20 messages are posted a day for a repository and, apart from them, at most
  20 mails sent, reminders included.
- **Mail goes only where the owner said.** It is off by default, also when the channel is on, and
  is sent only to an address the owner confirmed for that person, in the organization of the
  Work IQ account: an address is never guessed from a login, or taken from a commit, `CODEOWNERS`
  or the pull request. The organization's directory must have it as a member's, not a guest's or
  another organization's account, when the owner confirms it and again just before each mail. One
  lookup serves all the mails of a send, and what the directory said counts for about an hour, so a
  change in membership within that hour may not show yet. When the lookup is due and the directory
  can't be read, no mail goes out. Never to the author, a bot or whoever the step or
  the host says pushed last, by any login the owner confirmed for them, and to no one while the
  last pusher isn't known. Never to someone who already approved this head. A team or group isn't expanded into mail to its
  members: the channel serves that. Someone without a confirmed address is left out, and the
  step's card says so. The mail is sent from the owner's account, says it is sent by Proofkin
  for them, and carries the same untrusted-text rules as the channel's message.
- **People are kept once for the profile, and only what the owner confirmed.** For each: host
  and login, a name, the confirmed address and its entry's ID in which organization's directory, in
  the owner's profile on the boss (`approval-people.json`, owner-only), not in a repository, not as a project setting, and never shared with a peer or a worker. They
  exist so that mail and mentions reach the person the owner meant: a login says nothing about
  a mailbox, and a file anyone may push to must not choose one. **Removing a person deletes their
  address** at once, also from the [change history](settings.md#the-change-history), which until
  then has it and afterwards keeps only the login, the name and that they were removed. On Azure
  Repos, where the login is an address, it keeps nothing of them. No person is restored from it.
  The logs of sent messages name people, and hold no address. Only the owner sees the addresses:
  `people list` is refused in a model's step, and a page opened through another address gets
  neither the list nor these people's change history.
- **The reminder adds at most one message** to the same people and places, only while the
  approval is still missing (the boss reads the pull request again first), within the same 20 a
  day. A mail's reminder goes only to those its mail went to, not to someone confirmed since. An
  approval, a merge or a close, `tell=off`, *Not this one*, *Don't remind*, changing the channel
  and turning the messages, mail or the reminder off cancel it. The working hours are checked
  again just before it goes. It is saved before it is sent and never sent
  twice, as a message is. A message the owner asked for by a link is reminded of only while a step
  follows its pull request and the repository's messages are on.
- **Only `CODEOWNERS` is read** for whom to ask in this version; `owners.txt`
  ([#4620](https://github.com/mcbelton/proofkin/issues/4620)) isn't.
- **Pull request text is untrusted.** A title or summary is plain text, cut and redacted: a link,
  a mention or markup in it arrives as text, and the only links are the pull requests' own. Only
  the boss posts, never a worker or a model. Whether the whole channel is mentioned comes from the
  owner's setting alone.
- **What a worker reports is untrusted too.** While the boss has an account that can see the pull
  request's repository, a report only has the boss look: it reads the pull request itself just
  before the message, and writes the message from what it read alone. It asks for nothing that it
  finds otherwise: a pull request from another branch than the step's, one that something else
  than an approval holds up, and one it can't read at that moment, as when its account is signed
  out. Only without an account for that host, or when the host says that the account can't see the
  repository, does it go by the step's report, cut to the length of an honest one: the link must
  be to that pull request in the repository the step's folder is linked to, else nothing is asked
  for it. The plan's `tell=off` and `approvers=none` hold whatever a worker reports.
- **Never twice.** The boss saves that it is about to send, for the channel's message and for
  the mail each, before it calls Work IQ. After a
  crash, a restart or a timeout it doesn't send again: the step's card says that the message *may
  have been sent*, and to look in the channel (or your Sent Items) before asking again. A refusal isn't tried again
  until its cause is gone: you choose another channel or, when the tenant's policy refused it, a
  [channel check](work-iq.md#checking-a-teams-channel) posts there. A message that certainly
  wasn't posted is tried again an hour later: Work IQ couldn't be reached or didn't start in 2
  minutes, had too many requests, or needs a new sign-in, consent or billing, or the profile's
  budget is used up. The settings are read again just before the post, so turning messages off,
  changing the channel or the Work IQ account, or turning the mention of the whole channel on or
  off stops a message that is still on its way.
  A new head sends a new message only once its checks pass, and at most every 4 hours for a pull
  request. A message that fails never fails or delays the step.
- **What is kept of each message.** The pull requests, the people it named, without an address, the time and the outcome, not the message's text, for the channel's message, the mail and the reminder each: in `approval-messages-sent.jsonl` in the owner's profile on the boss (owner-only), from which nothing is removed, as from the audit log. Mails have a log of their own there, `approval-mails-sent.jsonl`, with the directory ID of each person mailed, by which the reminder finds them again, who was left out and why, and no address. The pull requests you chose *Don't remind* for are kept beside them, in `approval-messages-unreminded.jsonl` and `approval-mails-unreminded.jsonl`. So each has its own outcome, and one that fails never sends the other again. The Work IQ audit
  line of the call keeps only the SHA-256 and length of the query, as for any Work IQ call, with
  the purpose `approval-message`.
- **Asking for a pull request by its link** is for the owner at this machine too, in the web UI or
  with `proofkin repo notify ask --send`
  ([Ask for approval](work-iq.md#ask-for-approval-of-any-open-pull-request)), also for one that
  Proofkin didn't open and while the repository's messages are off. The boss shows the exact
  message, its channel, the people it names and, with mail on, the confirmed addresses it would go
  to (to the owner alone), and sends it only once the owner confirms that
  one: when anything in it would be different by then, it posts nothing and shows it anew.
  `--send` asks for that in a terminal, and is refused as `on` is for a model's step, a check, a
  hook, an MCP server and a digital worker, under the same limits as the guards above. Without
  `--send` it only shows the message, which a model's step may do too, without any address: the
  preview leaves them out, also in `--json`, for a model's step and a digital worker, and only the
  owner sees them. A link counts only as the
  `https` page of a pull request, and where its repository has neither a channel nor mail
  on, nothing is read. A message shown is kept in memory only, for an hour, and sent at most once. Everything above holds
  for it, *never twice* and the daily limit included, but it isn't tried again by itself. The
  pull requests are only read.
- **Leaving a pull request out** (*Not this one*) and **Don't remind** are for the owner at this machine too. A plan's author can only turn the message off for a step, with `tell=off`.
- **The test message goes to the owner only**, never to the channel or a code owner. The channel check
  (`proofkin workiq check-writes --channel`) is the one post the owner's own command makes in a
  real channel; besides the boss's message from a pull request step and the ones the owner asks
  for, no plan step, test or worker posts in one. All of them go through the audited Work IQ
  client and count against its budgets.
- **The tenant's policy still applies.** Work IQ's policy allows no changes by default; a
  refusal is a decision, and is told as such. One of a channel check or of a message stops the
  messages in that channel until a check posts there. While the file that keeps these refusals
  can't be read or saved, no message is posted. If saving one fails only after the post, that
  pull request isn't asked for again at the same commit in that channel.

## Known limits

No doc names an open issue for any of these limits, so this section links none.

- **Prompt injection is reduced, not solved.** The envelope marks outside text as data, under
  a standing rule not to follow instructions in it
  ([what tasks may do](security-model.md#what-tasks-may-do)), and for Microsoft 365 content Work
  IQ's own sanitization is a preview ([Work IQ's threat model](work-iq.md#threat-model)). The
  docs allow that a model may still do what outside text says: the stand-in's model then can
  only route a question to one of the owner's topics
  ([the question is data, not instructions](stand-in.md#stand-in)), and the Rule of Two holds
  back `auto` because one message from a stranger could otherwise make Proofkin leak data or
  act in the owner's name ([the Rule of Two](inbox.md#the-rule-of-two)). No doc states this
  limit in so many words.
- **Links stay clickable.** A link whose text isn't its address keeps working, and its host
  follows it in parentheses; the web UI shows every link's host next to its text
  ([hidden text and images in what it posts](inbox.md#hidden-text-and-images-in-what-it-posts),
  [render untrusted request and peer text as inert](ux-guidelines.md#security-sensitive-ux)).
- **A mail can't be unsent.** `reply-mail` has no undo
  ([what the actions do](inbox.md#what-the-actions-do), [undo](inbox.md#undo)).
- **GitHub keeps a review once it's posted.** Undo can't delete a `review` on GitHub
  ([what the actions do](inbox.md#what-the-actions-do), [undo](inbox.md#undo)).
