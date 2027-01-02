# Microsoft 365 work context (Work IQ)

Preview. [Work IQ](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/mcp/overview)
is Microsoft's MCP server for Microsoft 365: cited results from your mail, meetings, files,
Teams and people, and answers from Microsoft 365 Copilot or your organization's agents, as
the signed-in person, under the tenant's permissions, sensitivity labels and policies.

This page goes from a tenant without Work IQ to a first question or plan ([Set up and
use](#set-up-and-use)), then says what Work IQ offers, how Proofkin uses it ([How it
works](#how-it-works)), the [threat model](#threat-model), how it is [tested](#testing) and
why it is built this way ([Design notes](#design-notes)). For trust, privacy and compliance
in one page, see [Trust, privacy and compliance](trust.md).

The [stand-in](stand-in.md) uses Work IQ to answer for you in your Teams chats while you're
away, labeled as AI, from the topics you choose. Its calls count on its own daily budget
([9. Audit, usage and budgets](#9-audit-usage-and-budgets)).

## Set up and use

<a id="1-your-admin-sets-it-up-once-per-tenant"></a>

### Your admin sets it up (once per tenant)

Choose how agents connect:

- **Through Microsoft's Work IQ CLI**: for tenants that approved the Work IQ CLI app. Nothing
  to register: each user installs the CLI (`npm install -g @microsoft/workiq`, or from your
  internal npm feed with `--registry`) and accepts its EULA once with `workiq accept-eula`.
  Proofkin never accepts it for you.
- **Proofkin's own sign-in (hosted)**: the tenant registers its own client app (not a
  published plugin's or the CLI's), and Proofkin keeps the refresh token in the profile's
  secret store.

Each step has a check: after it, `proofkin workiq doctor` gets past that point (see
[Checking the Work IQ connection](commands.md#checking-the-work-iq-connection)).

| Step | Who | What | Check |
| --- | --- | --- | --- |
| 1. Turn Work IQ on in the tenant | Tenant admin | Create the Work IQ resource's service principal: `az ad sp create --id fdcc1f02-fc51-4226-8753-f668596af7f7` | Sign-in and the doctor no longer report AADSTS500011 or AADSTS650052 |
| 2. Register the client app (hosted only) | App admin | Entra admin center, App registrations, New registration: single tenant; platform **Mobile and desktop applications** with the redirect `http://localhost`; under Authentication, **Allow public client flows** on (for `--device-code`); under API permissions, the delegated `WorkIQAgent.Ask` permission of Work IQ, then **Grant admin consent** | `proofkin auth login workiq --tenant <tenant> --client-id <app-id> --profile P` signs in (Proofkin explains AADSTS65001, 700016, 90002 and 7000218 when it doesn't) |
| 3. Assign the users | App admin | Enterprise applications, the app, Properties: **Assignment required** on; Users and groups: add the users or a group | The sign-in no longer says AADSTS50105 (you are not assigned) |
| 4. Billing | Billing admin | Usage-based billing, and a spending policy that covers those users and the Work IQ API | The doctor's **retrieve** check no longer reports a billing error |
| 5. The Work IQ MCP policy | Microsoft 365 admin | Microsoft 365 admin center, Agents, Tools, Work IQ MCP: the read tools on (`retrieve`, `ask`, `fetch`, `list_agents`); changes are blocked by default, so leave them off unless needed. A change takes up to 24 hours | The doctor's **tools** check finds `retrieve` |
| 2. (CLI instead) | Tenant admin | Grant admin consent to the Work IQ CLI app, as Microsoft's [Work IQ repository](https://github.com/microsoft/work-iq) says | `proofkin auth login workiq --cli --profile P` signs in |

### Sign in and check

```powershell
# the Work IQ CLI (signed in by itself; Proofkin finds it on the PATH or in npm's global folder)
proofkin auth login workiq --cli --profile me
# or the hosted sign-in, with the app from step 2 (--device-code on a machine without a browser)
proofkin auth login workiq --tenant contoso.onmicrosoft.com --client-id <app-id> --profile me
proofkin workiq doctor --profile me      # five checks; a failure says the fix and who makes it
```

The options of each sign-in are in [Sign in](accounts-and-profiles.md#sign-in). `proofkin auth status` shows the
account, `proofkin auth logout workiq --profile me` removes it. What each connection does is in
[1. Account and sign-in](#1-account-and-sign-in) and what the doctor checks is in
[10. Diagnostics and the web UI](#10-diagnostics-and-the-web-ui).

### Use it

| What | How | Details |
| --- | --- | --- |
| A conversation with Microsoft 365 Copilot or one of your organization's agents | **Chat** > **Ask an agent**, or `/ask-m365` in the terminal agent | [Asking Microsoft 365 in chat](#asking-microsoft-365-in-chat) |
| The next steps a chat answer points to (a reply, an answer to an invitation, an event), each made once you press its card's button | `proofkin workiq changes on`, then **Chat** > **Ask an agent** | [Next steps from an answer](#next-steps-from-an-answer) |
| A step that starts from what Microsoft 365 has on its subject | `workiq=all` or `workiq=email,files,...` on the step | [Microsoft 365 search in a step](plans.md#microsoft-365-search-in-a-step-workiq) |
| A step answered by Microsoft 365 Copilot or one of your organization's agents | `@workiq` as the step's target, `agent=<id>` from `proofkin workiq agents` | [Asking Microsoft 365 in a step](plans.md#asking-microsoft-365-in-a-step-workiq) |
| A model that searches Microsoft 365 while it works | `mcp=workiq` on a step for your own worker, whose folder offers it (`proofkin mcp add <folder> workiq --workiq`) | [Work IQ as a tool for tasks](security-model.md#work-iq-as-a-tool-for-tasks-mcpworkiq) |
| Cited results kept as a knowledge topic for `context=` | `proofkin kb import workiq <topic> --query <text> [--from SOURCES] [--max-chars N] [--max-results N]` | **Importing from Microsoft 365** under the knowledge base, and [5. Work context in plans](#5-work-context-in-plans) |
| A peer that may receive some of it | `proofkin peers allow <peer> --profile me --m365 General,Public,unlabeled` | [Security model](security-model.md) and [4. Data boundary](#4-data-boundary) |
| Changes in Microsoft 365 a plan makes once you sign them off | `proofkin workiq changes on`, then `@workiq apply=STEP` after an `approve @me` step | [Making Microsoft 365 changes in a plan](plans.md#making-microsoft-365-changes-in-a-plan-workiq-apply) |
| Changes in Microsoft 365 your digital worker's task makes, each once you sign it off | `proofkin workiq changes on [--wait 5m]`, and `proofkin mcp add <folder> workiq --workiq --changes` | [Work IQ as a tool for tasks](security-model.md#work-iq-as-a-tool-for-tasks-mcpworkiq) |
| Being told by mail or in Teams when a sign-off waits for you | `proofkin workiq notices mail`, or `proofkin workiq notices teams --chat <id>` (`--list` shows your chats) | [Sign-off notices in Teams or mail](commands.md#sign-off-notices-in-teams-or-mail) |
| What it cost and the limits | `proofkin workiq usage`, `proofkin workiq budget --per-day N --per-run N` | [Work IQ audit file and budgets](commands.md#work-iq-audit-file-and-budgets) |
| A live check that Proofkin's writes work, on your own mail, Teams chat and status message only | `proofkin workiq check-writes --account <you> --mail --chat <id> --status` | [Testing](#testing) |
| A check that Proofkin can post in a Teams channel you choose | **Check a channel…** on the Work IQ card, or `proofkin workiq check-writes --account <you> --channel "<team>/<channel>"` | [Checking a Teams channel](#checking-a-teams-channel) |
| The Teams channel for messages that ask a repository's code owners for approval, sent by a pull request step; optionally mail to the code owners you confirmed, and one reminder | `proofkin repo notify on --repo R --channel "<team>/<channel>"`, `proofkin repo notify set --repo R --mail on --remind 8h` | [Messages to code owners](#messages-to-code-owners) |
| Asking code owners to approve open pull requests you name, also ones Proofkin didn't open, once you confirm the text | `proofkin repo notify ask URL --send`, or **Ask for approval…** | [Ask for approval](#ask-for-approval-of-any-open-pull-request) |

What keeps your work data yours (who gets what, and the checks on every send) is in
[4. Data boundary](#4-data-boundary).

A first plan to try (`/plan first.plan` in the agent, or the web UI's plan editor), with one
of your own digital workers as `helper`:

```text
find @helper workiq=files,email What do my recent files and mail say about the launch? Answer in three sentences.
ask @workiq What changed in the launch plan this week?
```

#### Asking Microsoft 365 in chat

In **Chat**, choose **Ask an agent** in the composer's conversation select, then **Responder**
(in the same toolbar row) and select **Microsoft 365 Copilot (Work IQ)** or a
named agent. No plan, digital worker or model provider is needed. Microsoft 365 responders take
no **Look up context** chip, **Model** or **Reasoning**, and the composer's **?** popover
carries the Work IQ sign-in note. If those responders are
missing, sign in on the **Work IQ** card or run `proofkin auth login workiq --cli --profile me`.
The question shows at once with the time it has waited, Work IQ's progress (Proofkin asks
for it with `_meta.progressToken` and reads the reply as it streams), and **Stop**. It runs
as a task under **Tasks**, and its conversation is kept in your profile: it comes back after
a reload or a restart and goes on from there, Work IQ getting that responder's latest turns
in it within its token budget ([Work IQ conversations](#work-iq-conversations),
[Chat conversations](web-ui.md#chat-conversations),
[What a question carries of its conversation](chat-context.md)). An ask waits up
to three minutes, is not sent again after a timeout, and past the limit offers **Try again**.

**One status line while it runs.** Under the question, a single line updates in place from
the turn's real tool events, for an answer from this agent's model, a peer's agent using Work
IQ, or Microsoft 365 directly: for example *Checking mail and calendar · 2 running · 3
complete · 18s* (#2757). It is made from the turn's tool summary ([3. Content policy](#3-content-policy)).

- **Shows**: what is being checked, only as far as it is reliably known (mail, calendar or
  Teams; otherwise *Checking Microsoft 365*, and *Running a tool* for any other tool); how many
  calls are running, queued (where the transport says so), retrying, complete and failed; the
  elapsed time; *Stopping…* after **Stop**; and *Checked …* while the answer is written after
  its calls are done. A call that failed while others went on shows as a count, and the answer
  still comes. It shows no total before one is known.
- **Never shows**: a query, a tool's arguments or output, a person's or item's identifier, or
  the model's reasoning. The line belongs to its turn and to the chat that asked: no other
  turn or requester sees it.
- **Doesn't get in the way**: it is one line, not a message in the conversation, and it
  doesn't move the scroll. Partial answers show as before and **Stop** stays usable; the line
  ends with the turn, also when it fails or is stopped. A screen reader isn't read each count:
  it hears that calls failed, and the line once they are done or stopped.
- **Older peers and providers without tool events** show what they did before: Work IQ's
  progress text and the time waited, with no counts.

**Reads overlap.** Independent Work IQ reads submitted together (mail, the calendar, several
Teams chats) run at the same time, at most three at once through the Work IQ CLI:
[Overlapping independent reads](#overlapping-independent-reads-2757) has the rules.

In the terminal agent:

```text
/ask-m365 What changed in the launch plan this week?
/ask-m365 Who announced the change?
/ask-m365 --new
/ask-m365 agent=sales:1 Which accounts should I follow up with?
```

Use the id from `proofkin workiq agents --profile me` for `agent=<id>`. A terminal
follow-up uses the same responder until you start a new conversation or choose another; the
terminal's conversation is kept only while the agent runs.
Both chat and terminal use Work IQ's `ask` tool with the same content policy and daily
budget as a plan: results that aren't allowed are counted but not shown, and secrets are
redacted. The audit keeps the question's hash and length, not its text, earlier turns or
the answer. The private **Tasks** history and the kept conversations are separate from the
audit and evidence runs.

#### Next steps from an answer

Under an answer in **Chat** > **Ask an agent** from this agent's model, Microsoft 365
Copilot or a Work IQ agent, **Next steps in Microsoft 365** offers the steps the answer points
to, as cards ([#1745](https://github.com/mcbelton/proofkin/issues/1745)): a reply in Teams or
mail, an answer to an invitation, an event or a reminder. Each is made once, by your press on
its card's button. A peer's answer, a question that failed or was stopped, and the terminal's
`/ask-m365` offer none. To make one, turn Microsoft 365 changes on for the profile
(`proofkin workiq changes on --profile NAME`).

An event's title is short, its body says what to do or what to discuss, a reminder or a
meeting is chosen from your question, and its times are in your time zone
([more](#actions-from-chat)).

[Actions from chat](#actions-from-chat) says how the steps are proposed and checked, what a
card shows, how its button signs off exactly that change, how it ends, what is audited and
the routes. The same answer can also offer steps through your other tools: a comment or review
on a pull request, a plan, a digital worker's task or an MCP tool
([#1746](https://github.com/mcbelton/proofkin/issues/1746)); **Chat** under
[Web UI](web-ui.md) describes their cards.

#### People in the directory, from chat

So that a meeting's attendees can be addresses the question gives
([#1213](https://github.com/mcbelton/proofkin/issues/1213)), `@` in the chat composer also
suggests people in the owner's organization
([#4260](https://github.com/mcbelton/proofkin/issues/4260)); **Chat** under
[Web UI](web-ui.md) says what the owner sees and how a picked person is kept in the question.

- **Only on the owner's agent.** Use a direct local tab, not a remote connection or a
  digital worker. Work IQ must be signed in, Microsoft 365 changes on for this profile and
  the machine [company-managed](work-repositories.md#microsoft-365-content).
  Otherwise `@` suggests peers and agents only.
- **Only while typing.** After a short pause in a name of at least two characters after `@`,
  or in a meeting card's **Attendees** field, Work IQ `fetch` looks up directory members by
  name or mail prefix. There's at most one search at a time. The page shows each member's
  name, job title if available and address. It doesn't cache searches or results. The audit
  (purpose `people-search`) keeps neither the prefix nor its fingerprint or results.
  Only what you choose goes into your question or edited meeting draft.
- **On a budget of its own.** Searches have 100 calls a day, apart from the profile's daily
  budget, so suggestions never use up the calls that Next steps and plans need. Once they are
  used up, `@` suggests peers and agents only; reload the page the next day to search again.
- **One connection.** Searches share one Work IQ connection, with its access token in memory
  or its Work IQ CLI process. The agent drops it once it sees that you signed out, switched
  accounts or can't search any more. It also stops a CLI that is still reading the directory
  when a search times out (after eight seconds); the next search starts it again.
- **Not for a question to a peer.** Selecting or `@`-mentioning a peer stops suggestions
  from the directory and holds a question with picked addresses until you remove them or ask
  your own agent. A question with picked addresses skips shared-notes lookup too.

`GET /api/workiq` reports `people_search`. The page sends `POST /api/workiq/people`
with `{"q":"Ana"}` in the body, not the URL. The agent checks access again and returns
`available` and `people` (up to eight `name`, `title`, `address` entries), or
`{"available":false,"people":[]}` when disabled or the day's searches are used up. Responses
say `Cache-Control: no-store`.

### Work IQ troubleshooting

When a tool fails, Proofkin shows Work IQ's first sentence, with secrets redacted
([2. Client](#2-client) has the rules). The step numbers in the table are those of
[Your admin sets it up](#your-admin-sets-it-up-once-per-tenant).

| Symptom | Fix |
| --- | --- |
| `the Work IQ CLI says its EULA is not accepted` | Read the EULA ([Work IQ repository](https://github.com/microsoft/work-iq)) and run `workiq accept-eula` yourself. |
| `there is no Work IQ CLI at ...`, or `npx` fails | Install the CLI (`npm install -g @microsoft/workiq`, with `--registry <feed>` if the public registry is blocked), or give its path: `--cli-path`. |
| `AADSTS500011` or `AADSTS650052` | The tenant has no Work IQ service principal: step 1. |
| `an admin must grant consent for this app` (AADSTS65001) | Step 2's **Grant admin consent**; the message has the consent address. |
| `you are not assigned to the app` (AADSTS50105) | Step 3. |
| `the app doesn't allow public client flows` (AADSTS7000218) | Step 2's **Allow public client flows**, for `--device-code`. |
| `Entra doesn't know this client id or tenant` | Check `--client-id` and `--tenant` against the app registration. |
| `the token's audience is ..., not Work IQ` | The app lacks the `WorkIQAgent.Ask` permission of Work IQ: step 2. |
| The doctor says the CLI may still be starting or signing in | Run `workiq ask -q "hi"` to check the CLI's sign-in, then run the doctor again. If no data tools appear, check the CLI's sign-in before asking an admin to change anything. |
| The doctor says Work IQ does not offer `retrieve` | If you're using the hosted connection, or the CLI lists data tools but not `retrieve`, ask an admin to enable `retrieve` in the Work IQ MCP policy (step 5). |
| A billing or spending policy error | Step 4. |
| `sign in again` after a while | The refresh token expired or was revoked: `proofkin auth login workiq ...` again. |
| `the daily Work IQ budget ... is used up` | Wait for tomorrow, or raise it: `proofkin workiq budget --per-day N --profile P`. |
| A step for a peer is refused for its Microsoft 365 content | The peer's grant doesn't cover those labels: `peers allow <peer> --m365 <labels>`, or send the step to your own worker on a managed machine. In a [flow from an idea](from-an-idea.md#from-an-idea-1), pick **Run without that content** instead, and leave the Knowledge field empty. |
| A step, sign-off or attachment is refused with *Microsoft 365 content stays on managed machines* | The member's machine is personal or not known to be managed, so it gets no Microsoft 365 content, grant or not. Send it to a member on a managed machine, or, if its machine is company-managed, run `proofkin agent device managed --profile <its profile>` there and start its agent again ([more](work-repositories.md#microsoft-365-content), [the messages](troubleshooting.md#what-the-messages-mean)). |
| `kb import workiq` writes nothing | Every result was withheld because Work IQ didn't mark it `allowed`; try another query. |
| `the retrieve tool reported an error: An error occurred invoking 'retrieve'` | If a step or import used Work IQ's `copilot` search (`all` or a list with `connectors`), Proofkin tries `grounding` once without connectors, unless `connectors` was the only source. If it still fails, follow the `grounding` error. For connectors alone, try rewording the query; for a query that doesn't need connectors, name the other sources to search (`workiq=email,files`, or `--from email,files`). |

## What Work IQ offers

| | |
| --- | --- |
| MCP endpoint | `https://workiq.svc.cloud.microsoft/mcp` (streamable HTTP). Its metadata (`/.well-known/oauth-protected-resource/mcp`) names the authority `https://login.microsoftonline.com/organizations/v2.0` and the scope `WorkIQAgent.Ask`. |
| A2A endpoint | `https://workiq.svc.cloud.microsoft/a2a` (A2A 1.0 with `A2A-Version: 1.0`); agent cards at `/a2a/.well-known/agent-card.json`. |
| Tools | `retrieve` (cited search over mail, meetings, files, Teams, people and connectors), `ask` (an answer from Microsoft 365 Copilot or a declarative agent), `fetch`, `fetch_blob`, `search_paths`, `get_schema`, `list_agents`, `discover`, `call_function` (read only by its annotations). Changes: `create_entity`, `update_entity`, `delete_entity`, `do_action`. `tools/list` is the source of truth. |
| Permissions | Delegated only, each needing admin consent: `WorkIQAgent.Ask` (ask agents; reads *and* writes), `WorkIQ.Read`, `WorkIQ.Act`. Resource `api://workiq.svc.cloud.microsoft` (app id `fdcc1f02-fc51-4226-8753-f668596af7f7`). |
| Tenant setup | The resource's service principal, a client app registration with admin consent, usage-based billing with a spending policy covering the users, and the Work IQ MCP policy (changes are blocked by default; policy changes take up to 24 hours): [Your admin sets it up](#your-admin-sets-it-up-once-per-tenant). |
| CLI | [`@microsoft/workiq`](https://github.com/microsoft/work-iq) (npm): `workiq mcp` is a local stdio MCP server that signs in by itself with Microsoft's Work IQ CLI app. |

Retrieval results are in `structuredContent["application/vnd.ms-workiq.retrieval"].results`
(the MCP `content` array can be empty): each has `markdown` with `[^h1]` citations, `webUrl`,
`entityType`, `resourceMetadata`, `sensitivityLabel` and `contentProtection`. Only
`contentProtection: "allowed"` is an allow decision; a missing, failed, blocked or unknown
value is not. A call failed if it has `isError: true` or `stoppedReason: "error"`, possibly
with `errorCode`, `recoveryAction` and `retryAfterSeconds`. Policy denials must not be retried.

What the Work IQ CLI 1.0.1 returned in a Microsoft tenant (seven queries, 36 results;
[#94](https://github.com/mcbelton/proofkin/issues/94)):

| Result | `entityType` | `resourceMetadata` | `sensitivityLabel` | `contentProtection` |
| --- | --- | --- | --- | --- |
| Files | `Files` | `document.title` | an object: `displayName`, `id`, `color`, `priority`, `isEncrypted`, `tooltip` | `allowed` |
| Mail | `Emails` | `email.subject`, `email.sentTime` | the same object | `allowed` |
| Meetings | `Meetings` | `meeting.title`, `meeting.startTime` | none (no key) | `allowed` |
| Teams messages | `Chats` | `chat.title` | none | `allowed` |
| People | `People` | `web.title` | none | none |

- No result had a `relevanceScore`: results keep Work IQ's order. Every one had `webUrl`,
  `entityUrl` and `resourceId`.
- `structuredContent` also has `@workiq.untrustedContent`, a notice (a string) that the
  content is untrusted. Proofkin treats all of it that way anyway.
- No result had an empty or null `sensitivityLabel`: meetings, chats and people have none at
  all, so their sensitivity isn't known and they go to no peer (the `unlabeled` grant matched
  nothing in this sample). People results have no `contentProtection` either: only the
  owner's own agent and digital workers get them ([3. Content policy](#3-content-policy)).
- `ask` gives its answer twice: as the text `content` and as `structuredContent.answer`, with
  the `conversationId`. It has no citations, so an answer has no labels and stays local.
  Work IQ's [tool reference](https://learn.microsoft.com/microsoft-365/copilot/extensibility/work-iq/mcp/tool-reference)
  documents the text as a JSON object with the answer in `response`: without a structured
  answer, Proofkin reads that, else the text as it is.
- `list_agents` gives no `structuredContent`: the agents are a JSON array in the text
  `content`, each `{agentId, name, provider}`.
- `initialize` names no user: Proofkin names the account from `--account`, else the CLI's
  default account (`workiq config show`).

Each tool carries MCP annotations (`readOnlyHint`, `destructiveHint`): in the CLI 1.0.1,
`retrieve`, `fetch`, `fetch_blob`, `search_paths`, `get_schema`, `discover` and
`call_function` are read only, `create_entity` isn't, and `update_entity`, `delete_entity`
and `do_action` are destructive. `ask` and `list_agents` have none. The CLI also offers
`accept_eula` and `get_debug_link`, which need the user's own confirmation.

## How it works

The diagram shows the parts; the numbered sections after it describe each (code comments
refer to them by number).

```mermaid
flowchart LR
  subgraph owner["Owner's machine"]
    direction TB
    acct["Account<br/>token source"] --> client["Work IQ client<br/>MCP over HTTP, or the CLI over stdio"]
    meter["Audit and budgets"] -.- client
    client --> policy["Content policy<br/>allowed only, labels, redaction, envelope"]
    policy --> plans["Plans<br/>workiq= · @workiq · kb import"]
    policy --> gw["Gateway<br/>/mcp/workiq/task-id"]
    gw <--> model["Task's model<br/>Copilot or Claude"]
  end
  client <--> wiq["Work IQ<br/>workiq.svc.cloud.microsoft"]
  plans -- "work context only to peers<br/>allowed to receive it" --> peers["Peers' agents"]
```

### 1. Account and sign-in

A profile gets a Work IQ account next to its provider sign-ins (`profile.json`, key `workiq`),
with one of two connections:

- **Hosted** (default): Proofkin signs in to Entra ID itself and calls the hosted endpoint.
  - The organization registers its own client app, as Microsoft asks (don't reuse a published
    plugin's or the CLI's client id): a public client (Mobile and desktop platform, redirect
    `http://localhost`, public client flows on for device codes) with the delegated
    `WorkIQAgent.Ask` permission and admin consent.
  - `proofkin auth login workiq --tenant <id-or-domain> --client-id <app-id> --profile P`:
    authorization code with PKCE (S256) on a loopback redirect (`http://localhost:<free
    port>`; the browser opens), or `--device-code` for headless agents.
  - Scopes `api://workiq.svc.cloud.microsoft/WorkIQAgent.Ask offline_access openid profile`,
    on the tenant's own authority (`login.microsoftonline.com/<tenant>/v2.0`), without a
    `resource` parameter (Entra rejects the MCP URL as a resource).
  - The refresh token is in the secret store (`<profile>/workiq`), replaced on every refresh.
    The access token lives in memory and is refreshed 5 minutes before it expires. A claims
    challenge (Continuous Access Evaluation) or `invalid_grant` asks the owner to sign in
    again.
- **CLI**: Proofkin starts Microsoft's Work IQ CLI (`workiq mcp`, else `npx -y
  @microsoft/workiq mcp`) and speaks MCP to it over stdio; the CLI signs in by itself and
  picks the tenant from its account. For tenants that approved the Work IQ CLI app:
  `proofkin auth login workiq --cli [--account <email>] [--cli-path <path>]`. The sign-in
  finds the CLI (on the PATH, else in npm's global folder, which a Node version manager keeps
  off the PATH) and saves where it is, so agents start the same one; `--account` is passed
  to `workiq mcp --account`. Proofkin never accepts the CLI's EULA for the owner; when the
  CLI says it must be accepted, before or after its usual EULA footer, Proofkin tells them to
  run `workiq accept-eula`. The footer alone doesn't mean that.

`proofkin auth status` shows the account (user, tenant, connection, token expiry) and
`proofkin auth logout workiq` deletes its token. A digital worker gets its owner's Work IQ
account only when the owner turns it on for that worker. Tokens are never in prompts, tool
arguments, logs or messages to peers.

### 2. Client

`src/workiq/` speaks MCP to Work IQ: `initialize` (keeping `Mcp-Session-Id`, and starting a
new session when the server forgets it), `tools/list` (cached; a missing tool is a clear
error) and `tools/call`, with JSON or SSE replies. When a tool missing from the cached list
is needed, the client waits 2 seconds and asks for the list once more, and keeps the new
list. Tool listings aren't audited and don't count against call budgets. It has typed calls
for `retrieve`, `ask`, `fetch` and `list_agents`. Every request sends a `client-request-id`,
and the response's request and correlation ids go into the audit and into error messages, so
admins and support can find the call. HTTP goes through `reqwest`, a direct dependency built
the way iroh builds it (rustls with the ring provider), so there is no second TLS stack.

Errors are classified, and only the safe ones are retried:

| Class | Seen as | Proofkin does |
| --- | --- | --- |
| Sign in again | 401 after one silent refresh, `invalid_grant`, a claims challenge | Fails, naming `proofkin auth login workiq` |
| Consent | `AADSTS65001`, `consent_required` | Fails with the admin consent steps |
| Denied by policy | 403, a policy `errorCode` or `recoveryAction` | Fails with who can change it and where; never retried |
| Billing | spending policy errors | Fails with the billing steps |
| Throttled | 429, `retryAfterSeconds` | Waits as told (at most 60 s, twice), else fails |
| Transient | 5xx and timeouts on read tools | Backs off with jitter, at most twice |
| Uncertain change | a change that timed out | Reported as uncertain; never sent again |

Only the read tools (`retrieve`, `ask`, `fetch`, `fetch_blob`, `search_paths`, `get_schema`,
`list_agents`, `discover`) are sent again after a throttle or a transient failure. A change
tool, or any tool not in that list, is sent once; the one exception is a 401, which is
rejected before it runs, so it is sent once more after the token is refreshed. Each error
has a class, a fix (what to do and who can do it) and the ids, and its message is one line.
When a tool reports the failure itself (`isError`), the message keeps what it said (its first
sentence): redacted, at most 300 characters. It leaves out the CLI's usual EULA footer (a `---`
rule, then `**Important:** Continued usage of this tool constitutes acceptance of the End User
License Agreement (EULA) found at …`), whether it comes before or after what Work IQ said.
The footer alone does not mean you need to accept the EULA again. A reply that says you must
accept it, before or after the footer, does: `proofkin workiq doctor`, chat answers and the
stand-in's log then say `the Work IQ CLI says its EULA is not accepted`, with the fix in
[Work IQ troubleshooting](#work-iq-troubleshooting).

**Calls sent together.** Through the CLI,
read tools sent together (and `tools/list`) run side by side, at most 3 in flight per client
(so per account); the CLI's answers are matched to their calls by id, whatever their order.
Anything else runs alone: a change tool, a tool not on that list (`call_function`
too, though the gateway treats it as a read), and the session handshake. Slots are taken in
the order calls come, so a change waits for the reads sent before it, and reads sent after it
wait for it. A crash of the CLI sends the reads in flight once more to a new CLI, which gets
the handshake again, and their call sink hears they are retrying; a change it may have made
is reported as uncertain, never sent again. A call's timeout covers starting the CLI, the
handshake, writing the call and waiting for its answer: a CLI that stops reading its input is
stopped when the timeout ends, and the call isn't sent again. A call whose caller stops waiting
before it is written is never sent.
A call whose caller stopped waiting, or timed out, keeps its slot until the CLI answers it,
so the CLI never has more than 3 at once; the CLI is stopped when only such calls are left
and one is past its time, or when it has had nothing in flight for 10 minutes, and the next
call starts it again. Throttle and back-off waits hold no slot. Budgets are reserved before
a call is sent, so calls sent together can't overspend them. A client given a call sink
(`Client::with_calls`) learns each tool call's phase: queued for a slot, running, retrying
after a throttle or failure, finished, or cancelled when its caller stopped waiting; and what
it reads (mail, calendar, Teams or Microsoft 365, from its paths or one capability), never its
arguments.

#### Overlapping independent reads (#2757)

A broad question may need mail, the calendar and several Teams chats, and these reads don't
depend on one another. When a task or an ask submits them together, they overlap:

| Transport | Independent reads |
| --- | --- |
| **CLI** (`workiq mcp` over stdio) | Overlap, **at most three in flight per client**. Each request has its own id and each response is matched to it by that id, so a fast read can finish before a slow one without mixing answers. An idle CLI process is closed. |
| **Hosted** (streamable HTTP) | Overlap as before. Nothing changed. |

- **Bounded.** A fourth read waits for one of the three to finish. Reads in a different
  account's or audience's client never share a process or a slot.
- **Still one at a time.** Writes (`create_entity`, `update_entity`, `delete_entity`,
  `do_action`: one exchange at a time, after sign-off, never sent again), a tool Proofkin
  doesn't know to be a read, a call that needs the result of an earlier one, and third-party
  MCP servers ([MCP servers](security-model.md#mcp-servers-owner-controlled-tools-for-peers-tasks)).
- **Every call is still its own call**: it is held to the budget, audited, subject to
  throttling and backoff and to its timeout, and stopped when the task or ask is stopped.
  Proofkin sends no extra query to fill the slots.

### 3. Content policy

Every result goes through one function before it reaches a prompt (`src/workiq/content.rs`):

1. Read `structuredContent`, never the `content` array, except where Work IQ gives what was
   asked for only there: an `ask` answer without a structured one, and the `list_agents` list.
2. For retrieval, keep only `contentProtection: "allowed"`. Count the rest by reason. One
   exception ([#241](https://github.com/mcbelton/proofkin/issues/241)): Work IQ gives People
   results (`entityType: People`) no `contentProtection` at all. They are directory entries
   (name, title, link) the owner can already see, so a People result without
   `contentProtection` is kept for the owner's own agent and digital workers (the `Local`
   audience) as if Work IQ had said `allowed`. Its label is what it carries: none today, so
   `unknown`, and nothing made from it goes to a peer. A peer never gets it, whatever its
   label and the peer's grant (`unlabeled` included): it is withheld and counted as missing.
   A People result whose `contentProtection` is `blocked` or any other value, and any other
   result without one, are withheld as before. `workiq=` steps, `kb import workiq`, the
   gateway's `retrieve` results for the owner's own tasks and the audit's retrieval counts
   all follow this. The Work IQ team was asked whether a missing `contentProtection` on
   People means `allowed` or "not evaluated"; if it means "not evaluated, withhold", the
   exception is removed.
3. Filter by the audience's labels. The owner's own agent and digital workers get every label;
   a peer gets only the labels the owner allowed for it (`unlabeled` is one of the choices).
   Labels are names each tenant defines, so the rule is an allowlist, not a ranking. A
   result without label information (no `sensitivityLabel`: meetings, chats and people, as
   Work IQ returns them) has an unknown sensitivity, so it goes to no peer; `unlabeled`
   allows a result whose label is empty.
4. Redact secrets (`redact`), cap the size (highest relevance first when Work IQ scores the
   results, else in its order; 16 000 characters by default) and wrap each result in the
   external-content envelope (`boundary`) with its source: title, type, date, label and link.

The prompt section says what it is: *Work context from Microsoft 365 (Work IQ). Cited and
unverified: use it to understand intent, not as proof.* `ask` answers are handled the same
way: their citations decide their labels, and an answer without citation metadata stays
local. The CLI's standalone `ask` answer has no result rows or protection status. Where
an `ask` reply does include protection decisions, blocked or unknown items are withheld;
result rows must explicitly be `allowed`. The text copy never replaces withheld results.

In **Chat > Ask an agent** and the terminal's `/ask-m365`, only the owner can ask
Microsoft 365. The owner sees the filtered answer and citations without a prompt envelope.
Browser answers are kept under **Tasks** and in their conversation in the owner's profile
([Work IQ conversations](#work-iq-conversations)), not in the activity feed or a run's evidence.
The current question and a bounded transcript of previous turns go directly to `ask`;
only the current question is hashed in the audit (`chat-ask`). No content goes through
a peer or its shared-notes lookup. Once a browser answer is kept, that question and the
filtered answer, with its citations in the external-content envelope, go to this agent's own
model, which proposes the answer's next steps ([Actions from chat](#actions-from-chat));
nothing else of the conversation does.

**Tool progress.** While an **Ask an agent** answer is written, its task's progress carries a
summary of the turn's tool calls (`progress.tools`, `src/tool_progress.rs`): a `category`
(`mail`, `calendar`, `teams`, `microsoft365` for Work IQ reads of several sources or none it
can tell, `tool` when another MCP server's tools are among them), the `sources` when the reads
were of more than one (mail and calendar), counts of calls `queued` (only through the Work IQ
CLI, whose 3 slots make calls wait; over HTTP the field is left out), `running` (retrying ones
too), `complete` and `failed`, and a `state`: `running`, `retrying`, `cancelled` (none left,
and some stopped before they ended) or `done`. It names no query, path, argument, output, id
or reasoning, and has no total: the model may make more calls. It comes from the direct
Microsoft 365 ask's client, from the Work IQ gateway of a question's responder (this agent's
or a peer's, which sends it with its progress), and from Copilot's events for other MCP
servers' calls; Claude and Codex report no live MCP events, so their summary has only the
gateway's calls. Updates come at most every 250 ms while the turn runs, and none after it
ends. Each turn counts in a new tally, so nothing carries over from an earlier turn or another
asker's; the progress is cleared when the answer comes, when the turn fails, and on **Stop**.
When a peer answers, its summary reaches only the task that asked, and the asking agent keeps
only the counts and the sources of a question's summary, the sources only when it knows them
all (else the summary names none and says Microsoft 365). The peer also says the counts
in its progress text (*Tool calls: 1 done, 1 failed*), so an older asking agent still shows
them; an older peer sends no summary, and its progress text shows as before. The status line
under the question that shows this summary is described in
[Asking Microsoft 365 in chat](#asking-microsoft-365-in-chat).

<a id="4-what-keeps-your-work-data-yours"></a>

### 4. Data boundary

- **Grants per peer**, in the allowlist (`peers.json`), off by default. `proofkin peers allow
  <peer> --m365 General,Public,unlabeled` lets that peer receive work context with those
  labels; `--m365-tools` lets its tasks use this agent's Work IQ through the gateway (read
  only); `--m365 off` removes both. A grant to another person's peer (one not marked as
  yours, whose allowlist entry names an account that isn't yours or names none) gives it your
  content as you, so it says so first: `pal (bob) can receive your Microsoft 365 content
  labeled General, and use Work IQ as you`. Without a known account it says `pal can receive
  ...`. `peers allow ... --m365` and `peers github` change nothing until you add `--yes`, and
  the web UI's allowlist asks you to confirm. Each Work IQ call for that peer is audited with
  its account when one is known, and the **Health** card lists it by person
  ([MCP servers as you](security-model.md#other-peoples-peers-use-a-server-as-you)).
- **Origin**: content from Work IQ is marked, and so is everything made from it: a step that
  got work context or used the gateway, its output, a `@workiq` step's answer, and a
  knowledge topic imported or saved from them (front matter `origin: workiq` and `labels:`).
  Dependents (`after`) and `context=` inherit the mark. A step's mark is the union of the
  labels it got (`Step.m365`; the `workiq=` option and `@workiq` steps set the same field);
  a mark without labels counts as `unlabeled`.
- **Checked twice**: the plan check fails a step that would send marked content to a peer
  without a grant, or beyond its labels, naming the step, the peer and the grant to add. The
  runner checks again when it sends each task, and filters by labels then. When several members
  may not receive the content for the same reason, the check says so once (*steps 'spec' and
  'api' get Microsoft 365 content (labels: …) that office, laptop and lab may not receive: none
  of them has a Microsoft 365 grant*), not once for each member, with the peers and the grant
  commands folded under it. A grant is the owner's decision; in the
  [From an idea](from-an-idea.md#6-the-preview-and-editing-stage-1s-plan) preview the first
  choice is **Run without that content**.
- **Managed machines only** (#2311): a grant isn't enough. Marked content goes only to a member
  whose machine is company-managed, by what its hello last told, your own digital workers
  included ([Work repositories and company-managed machines](work-repositories.md#microsoft-365-content)).
  Squad placement skips a machine that is personal or not known to be managed for a step that
  carries it, the plan check refuses a step pinned to one, with a grant or without, and a
  sign-off or an attachment of such content is refused too. An agent on such a machine serves
  its own Work IQ to no peer's task either, whatever its `--m365-tools` grant.
- **Sharing scopes on top** (#1551): every knowledge topic also has a sharing scope, which says
  which peers a plan step may give it to (`private`, `own`, `peers` or `any`; see
  [Sharing your knowledge with peers](knowledge-sharing.md)). A topic whose mark has no label
  information, because it names no labels or names `unknown`, is `private` until its owner
  gives it a scope while it is so, one from before scopes too: no step's prompt has it, not even
  for the owner's own agent and digital workers. A topic whose mark names labels starts as
  `own`, as every new topic does. Both rules hold: a topic goes to a peer only within its scope
  (or once its owner approves it beyond it) and only within the peer's grant. Delegated
  knowledge approvals never cover a topic with a mark, labeled or not.
- **Results that hold it**: a worker's own memory can put a marked topic in a task (see
  [Digital workers](accounts-and-profiles.md#digital-workers)). Its signed evidence then names the
  labels, and the runner marks that step's result with them: later steps go only to peers
  granted them, `save=` marks the topic, and a lead's team results go back only to a
  requester granted what any of its steps held. Each task the runner sends names the labels
  of what it holds (`LlmTask.m365`), so a worker marks the lessons it learns from it.
- **Never on GitHub**: a tracked run comments its steps' results on their issues, and the
  repository may be public, so what a step that may hold Microsoft 365 content ended with
  (one that brings it, reads it through the gateway or is marked with it, one whose evidence
  names labels, and the steps after them) stays in the run's record: its comment says so
  ([#250](https://github.com/mcbelton/proofkin/issues/250)). That covers what steps end
  with, not the plan's text, which a tracked run posts too: the run's issue lists the
  claims (a new one is titled after the first), and each step's sub-issue holds its prompt.
  A plan imported from a document (`spec import --from`) quotes the document in its claims
  and steps, so the import writes `track: off` after a comment saying why (with the
  document's label, or "no label information"), and its summary says the plan isn't
  tracked. Tracking it takes changing that line knowingly; the plan check doesn't
  second-guess that ([#261](https://github.com/mcbelton/proofkin/issues/261)).

### 5. Work context in plans

- **`workiq=SOURCES`** on a step (`all`, or some of `email`, `meetings`, `files`, `teams`,
  `people`, `connectors`): when the step starts, its plan's agent runs `retrieve` with the
  step's task as the query, for the step's audience, and puts the result in front of the
  prompt. `all` and lists with `connectors` use the `copilot` strategy, the rest use
  `grounding`. If `copilot` reports the generic tool error `An error occurred invoking
  'retrieve'`, Proofkin repeats the search once with `grounding` without connectors. For
  `all`, the fallback searches email, meetings, files, Teams messages and people. There is
  no fallback for connectors alone, any other kind of error, or a search already using
  `grounding`. Both calls count against the budgets and are audited. The step's progress
  and sources say when it fell back; if both calls fail, the step shows the `grounding`
  error and says that the `copilot` search failed first.

  ```text
  spec @worker:app workiq=meetings,files Write the retention spec the November design reviews agreed on
  ```

- **`@workiq` steps** ask Work IQ (`ask`), or a declarative agent with `agent=<id>`
  (`proofkin workiq agents` lists them), as part of a plan. The answer is the step's output:
  cited context, never proof, so a `@workiq` step can't have `claims=` or `verify=`. It works
  with `save=` and `after`. (`@workiq apply=STEP` is another kind of step: it makes the
  Microsoft 365 changes step STEP proposed, once you signed them off; see
  [7. Changes in Microsoft 365](#7-changes-in-microsoft-365).)

  ```text
  decisions @workiq save=retention-decisions What did we decide about invoice retention in November?
  build after decisions @worker:app context=retention-decisions verify=test claims=RET-1 Implement the agreed retention rules
  ```

- **Knowledge import**: `proofkin kb import workiq <topic> --query "..." [--from
  meetings,files]` keeps cited work context as a topic (with its origin, labels, query and
  date) for `context=`. It uses the same fallback and reports it. The fallback doesn't apply
  to the gateway, where the model chooses the strategy and sees Work IQ's error. A new topic
  starts with the sharing scope `own`; one with a result without label information (`unknown`
  among its labels) is `private` until its owner gives it a scope
  ([Sharing your knowledge with peers](knowledge-sharing.md)).
- **Evidence**: the local run record keeps each call's sources, withheld counts and ids. The
  signed evidence, which can be shared, keeps only a hash of the context, the number of
  results and their labels.
- **Specs from documents**: `proofkin spec import --from <SharePoint or OneDrive URL>`
  (`*.sharepoint.com`, `*.sharepoint-df.com`, `onedrive.live.com` or `1drv.ms`)
  reads a Word, Markdown or text document through `fetch` (its driveItem at
  `/shares/u!<base64url of the URL>`, with its sensitivity label) and `fetch_blob` (its
  bytes, at most 4 MB), audited as `spec-import`. A document whose label protects it
  (`sensitivityLabel.protectionEnabled`) is refused after `fetch`, before `fetch_blob`: its
  content is encrypted. When either tool reports an error for the document, the error gives
  what it said. Its requirements become the plan's claims, as a Spec Kit `spec.md`'s do, and
  the document becomes knowledge topic `spec-<document>`
  (its text redacted, in an external-content envelope `workiq:document:<file name>`),
  marked `origin: workiq` with its label (`unknown` without one), so only peers granted that
  label get the steps that use it. Without a label it is also `private` until its owner gives
  it a sharing scope, so until then the plan's steps run without it, and their cards say so
  ([Sharing your knowledge with peers](knowledge-sharing.md)). Its plan says `track: off` (see
  **Never on GitHub**). The implement-speckit playbook takes the link in Plan mode too.

### 6. Work IQ as a tool for tasks (gateway)

A task's model can also call Work IQ while it works, through a local gateway rather than a
token:

- A folder offers it like its other MCP servers (`proofkin mcp add <folder> workiq
  --workiq`), and a step asks for it (`mcp=workiq`).
- In **Plugins & tools > MCP servers**, choose **Work IQ** when offering a server, or
  **Edit** an existing Work IQ server. Select individual **Discovery**, **Read**,
  **Write**, and **Actions** tools for that folder. New offers start with discovery
  and read selected, and writes and actions off. To offer no tools, pause the server.
  In the CLI, repeat `--tool` for
  the subset you want, for example `--workiq --tool fetch --tool search_paths`, or
  `--workiq --changes --tool fetch --tool do_action`. These settings apply to
  task MCP sessions, not to Chat or `@workiq` steps. A selected tool
  is available only if Work IQ offers it for the connection and the task's policy
  permits it. A chat question's responder gets no change tools, but an answer in Chat may
  offer next steps in Microsoft 365, which the owner makes from their cards, each once,
  without a folder's server ([Actions from chat](#actions-from-chat)).
- For each task the agent opens `http://127.0.0.1:<port>/mcp/workiq/<task>` with a random
  per-task bearer, closed when the task ends. The model's MCP config points there and the
  gateway adds the owner's fresh token, so long tasks keep working and the model never sees
  the token.
- Only read tools by default (`retrieve`, `ask`, `fetch`, `fetch_blob`, `search_paths`,
  `get_schema`, `list_agents`, `call_function`), and never one whose annotations say it changes things,
  whatever its name, except the change tools a session signs off (see
  [7. Changes in Microsoft 365](#7-changes-in-microsoft-365)). `call_function`'s
  results carry no labels, so like `fetch` it goes only to the owner's own tasks. A `fetch`
  answer needs no `contentProtection` mark, but any mark other than `allowed`, even inside
  a fetched entity's `data`, withholds the whole answer. Fetched entities aren't counted as
  retrieval hits in the audit. Every result goes through the content policy for the task's
  audience; every call is audited and metered; sizes are capped.
- When a `fetch`, `call_function`, `search_paths` or `get_schema` answer is cut at 16,000
  characters after redaction, the model gets a note inside the external-content envelope.
  It gives the full character count and any HTTP status codes Work IQ reported, in order.
  It suggests `$select` for fewer fields or `$top` for fewer items and doesn't count toward the cap.
- **Chat messages: no next link, a page of at most 20** ([#3178](https://github.com/mcbelton/proofkin/issues/3178)).
  On 12-18, `fetch` on `/chats/{chatId}/messages` returned no `@odata.nextLink`, and at most 20
  messages for `$top=50`. Proofkin doesn't depend on a link to page back through a chat. To read
  the messages before a given message, it reads them directly, with
  `$orderby=createdDateTime desc` and `$filter=createdDateTime lt` that message's time (see
  [The thread as context](stand-in.md#the-thread-as-context)); a draft follows such a read's
  link only when it has one. The stand-in's chat watcher reads the newest page for new messages
  since its checkpoint, and follows a next link only when Work IQ gives one, so a chat that gets
  more new messages between two polls than that page holds may lose some of them.
- `fetch_blob` is owner-only, like `fetch`. It returns text from Word, PDF, Markdown and
  plain-text files, capped at 100,000 characters with a truncation note. PDF text needs
  `pdftotext` on the agent's `PATH`. Other file types return just the name, type and size,
  with a note that they can't be read as text. The model never gets the Base64 bytes.
- **Changes, in a digital worker's task for its owner.** A task a digital worker runs for its
  owner (its session's audience is `Local`; the owner starts it from chat, Run task, the REPL,
  MCP or A2A on their own agent) also gets Work IQ's change tools when both the profile whose
  Work IQ account the worker uses (its owner's) has `workiq changes on` and the folder's
  server was added with `--changes` (`proofkin mcp add <folder> workiq --workiq --changes`;
  `--tool` still narrows the tools, and may name the change tools). Each change waits for the
  owner's sign-off of exactly that change ([7. Changes in Microsoft 365](#7-changes-in-microsoft-365)). Never a plan step's task, whose origin
  names a step (plans propose changes and `@workiq apply=` makes them), and never a peer's
  task, whatever its grant: `--m365-tools` stays read only.
- The server is called `workiq`, so a plan knows a step with `mcp=workiq` reads Microsoft
  365 content whose labels it never learns: the step is marked `unknown`, and nothing made
  from it goes to a peer.
- Its `initialize` answer tells the model to look up only what the task needs, and to request
  lookups that don't depend on each other (mail, the calendar, separate chats) together in
  one turn, so they run side by side ([calls sent together](#2-client)), where the provider
  supports that. A chat question's
  responder with Work IQ is told the same.
- Peers' tasks get it only with the `--m365-tools` grant, within that peer's labels, and only
  while this agent's machine is company-managed, as its hello tells: on a personal machine, or
  one not known to be managed, it refuses every peer's task that asks for it, its owner's own
  boss's too ([more](work-repositories.md#microsoft-365-content)). Codex tasks can't use MCP
  servers, so they can't use it either.

### 7. Changes in Microsoft 365

A step's model never changes Microsoft 365 itself, nor does a chat's responder: in Chat, an
answer offers its next steps as cards, and your click on one makes exactly its change, once
([Actions from chat](#actions-from-chat)). In a plan, a step proposes changes, you sign them
off, and a step with no model makes exactly those, once:

```text
draft @worker:app mcp=workiq Draft the replies to this week's open escalations from their threads
ok after draft approve @me Send these replies?
send after ok @workiq apply=draft
```

- **Allowed per profile.** `proofkin workiq changes on --profile NAME [--wait 5m]` sets
  `workiq_changes` in `profile.json`; they are off by default (`workiq changes off`). The
  tenant's policy still applies on top, and blocks changes by default. `proofkin workiq
  doctor` and the web UI's Work IQ card say whether they are on, and how long a task's change
  waits for its sign-off.
- **Proposing.** A step that a later step applies is told how to write its changes: one
  fenced `m365-changes` block in its result, one JSON object a line, `{"tool", "path",
  "body", "ifMatch"}`. `tool` is `create_entity`, `update_entity`, `delete_entity` or
  `do_action`; `path` is a Microsoft Graph path (it starts with `/`, with no host, no `..` and
  no control characters, at most 2 KB); `body` is a JSON object (optional for `do_action`
  when the specific action allows it, none for a delete);
  `ifMatch` is the ETag, for an update or a delete. At most 20 changes and 256 KB. A block
  that breaks a rule fails the step, naming the line and the rule; a result without a block
  proposes nothing, and the sign-off says so.
- **Signing off.** The `approve @me` step between them shows each change before its own
  words: a mail (`do_action` on `/me/sendMail` or `/users/{id}/sendMail`) as its recipients,
  subject and first 10 lines (at most 800 characters, HTML removed), any other change as its
  verb, path and the first 500 characters of its body; then the list's SHA-256, over its
  canonical JSON. The text is redacted, and the web UI shows it as text. Your signed answer
  covers the request's text (`prompt_sha256`), so it is for exactly that list. Only your own
  sign-off counts: the changes are made with your account. *Ask for changes* does the
  proposing step again with your note, and its new list is shown.
- **Making them.** `@workiq apply=STEP` checks that your approval is signed by your own
  agent, for a request whose SHA-256 is the one it signed and that shows STEP's list as it is
  now; otherwise it makes none. Then it calls each change once, in order, through the audited
  client (purpose `step`, within the run's budgets), and stops at the first one that fails or
  whose outcome isn't certain (a timeout, or a failure after it was sent). Its result lists
  each change and its outcome: *done* (the item's id, ETag and web link, when Work IQ gives
  them), *accepted* (202: Microsoft 365 finishes it later), *failed* (the classified error
  and its fix) or *outcome unknown* (check in Microsoft 365 before trying again), then the
  changes not made. A status of 400 to 499 means *failed*; a status of 500 or more means
  *outcome unknown*, whether Work IQ gives it in an answer or in a tool error. The report
  includes the status, error code and first sentence of the error message when available,
  redacted and shortened. A change is never sent again: if the agent stops
  while the step runs, the run that goes on fails the step instead of making any again.
- **The plan check** refuses an apply step, naming the fix, unless it runs after STEP through
  an `approve @me` step that runs after STEP, the profile allows changes and has the Work IQ
  sign-in, and no other step applies STEP. Its own words are optional (a note in the run). It
  can't have `claims=`, `verify=`, `mcp=`, `skill=` or `attempts=` (context, never proof), nor
  `agent=`, `save=`, `context=`, `workiq=` or a folder.
- **Never on GitHub.** The proposing step's result and the apply step's stay in the run's
  record ([4. Data boundary](#4-data-boundary)), even when the run is tracked.

**In interactive tasks**, while you're there to answer, a digital worker's task for you may
change Microsoft 365 ([6. Work IQ as a tool for tasks](#6-work-iq-as-a-tool-for-tasks-gateway):
with `--changes` on the folder's `workiq` server and changes
on in your profile; never a plan step's task or a peer's). Each change waits for your
sign-off of exactly that change:

- **The tools.** `create_entity`, `update_entity`, `delete_entity` and `do_action`, with the
  arguments Work IQ's own schemas give them: `parentUrl`, `entityUrl` or `actionUrl`;
  `jsonBody`, an object or a JSON-encoded string; `headers` with `If-Match`, for an update or
  a delete. The session lists them, though their annotations say they change things: that's
  what they are for. Any other tool whose annotations say it changes things stays refused.
- **Work IQ's `sessionId` and `agentId`.** Work IQ's schemas give the change tools two more
  optional arguments: `sessionId`, its telemetry ID for a task, which it asks for with every
  call, and `agentId`, null by default. The session lists the change tools without them (in
  each one's `inputSchema`, its `properties` and `required`), so the model isn't asked for
  them; the read tools' schemas are listed as Work IQ gives them. A change call that sends
  them anyway is taken: a `sessionId` (a string) and a null `agentId` are left out of the
  change, so they aren't signed off, shown in the sign-off or sent to Work IQ. An `agentId`
  that isn't null is refused before anyone is asked: a change can't name a Work IQ agent.
- **Checked.** Each call is held to the rules of a proposed change in a plan (**Proposing**, in
  this section). One that breaks a rule gets a tool error
  that names the rule, and nobody is asked.
- **Signed off.** The call becomes a signed approval request from the worker to your agent,
  as an `approve @peer` step's is, under **Waiting for your approval**. It is titled
  `Microsoft 365 change from <worker>`, and shows the change as a plan's sign-off shows one,
  its SHA-256, and the task it comes from (your task number, when it has one, and the first
  200 characters of its prompt). The model's call waits for your answer for up to `--wait` of
  awake time (`workiq_changes.wait_minutes`: 1 to 10 minutes, as `5m` or `5`; 5 by default).
- **Approved** (a verified approval signed by you, approving, whose `prompt_sha256` is the
  SHA-256 of the request's text): the change is made once, with exactly the call's arguments
  but `sessionId` and `agentId`, through the session's audited client. The model gets its
  outcome: *done* (the item's id, ETag and web link, when Work IQ gives them), *accepted*
  (202), *failed*, or *outcome unknown*. The ETag lets the model update or delete the item
  without fetching it first. As in plans, a 4xx status means *failed* and a status of 500 or
  more means *outcome unknown*, including when the status comes in a Work IQ tool error. The
  model gets either as a tool error with the status, error code and the first sentence of
  the error message when available, redacted and shortened.
- **Rejected, or asked for changes:** nothing is sent to Work IQ. The model gets *You didn't
  approve this change, so nothing was changed*, then your note.
- **No answer in time:** the request is withdrawn from your agent, so a late answer finds no
  request and makes nothing. The model gets *Not signed off within N minutes, so nothing was
  changed*.
- **Made once.** A change tool call is never sent again: the same call again is a sign-off
  of its own.
- **The model's MCP client waits long enough.** With change tools, the session's server gets
  a tool timeout of the wait plus 60 seconds: `timeout` (milliseconds) in Copilot's MCP
  config, and in the server entry the bridge gives Claude Code, which also lifts its
  60-second limit on each HTTP request. Codex tasks can't use MCP servers.
- **The task's result names them.** The session logs each change it made: its verb, path and
  outcome, never its body. When the task ends, the agent adds a **Microsoft 365 changes this
  task made** section at the end of its result, before it signs it, so its evidence, the
  activity and the task's card show them. Each change call is audited like any gateway call:
  purpose `gateway`, with its path's SHA-256.

**Sign-off notices in Teams or mail** (opt-in). When a sign-off waits for you, Proofkin can
tell you in Microsoft 365 as well, so you don't have to watch the web UI. You still answer it
in Proofkin: in the web UI, or with `/approve` in the agent's terminal.

- **What is sent.** One notice per sign-off that waits for you: a plan's `approve @me` step
  (including one that shows Microsoft 365 changes) and an interactive task's held change
  call. It holds the sign-off's title, the run's id and the step (or your task's number), the
  agent's name and how to answer; never the change's content, recipients or body, nor any
  step's result.
- **A change Proofkin makes with your account**, as an apply step makes one you signed off.
  You opted in once, so it needs no sign-off of its own: it goes through the audited client
  with purpose `notice` and counts against the budgets (a plan's, against its run's too); it
  is sent once and never sent again. A notice whose call Work IQ fails or refuses is told in
  the activity and recorded in the audit. A notice that can't be sent at all (no usable
  Work IQ account, an account address that isn't an email address, a chat id that isn't one)
  makes no call, so it is told in the activity only. Either way, the sign-off still waits.
- **It never lengthens the wait.** It is sent in the background, and a held call's wait runs
  from when the call was held.
- **Where it goes.** Off by default; you opt in once per profile:
  - `proofkin workiq notices mail --profile NAME`: mail to the signed-in account's own
    address (its UPN), with `do_action` on `/me/sendMail` and `jsonBody: {message: {subject,
    body: {contentType: Text, content}, toRecipients: [{emailAddress: {address: <UPN>}}]},
    saveToSentItems: false}`.
  - `proofkin workiq notices teams --chat <id> --profile NAME`: a message in a chat you
    choose, with `create_entity` on `/chats/{id}/messages` and `jsonBody: {body:
    {contentType: text, content}}`. Before keeping the chat, Proofkin checks you are a member
    with `fetch` on `/me/chats/{id}?$select=id,topic,chatType`. `proofkin workiq notices teams
    --list` shows your recent chats (`fetch` on `/me/chats?$select=id,topic,chatType&$top=20`)
    to pick from. Both reads are audited as the command's own.
  - Teams' "chat with yourself" (`48:notes`) isn't in the Microsoft Graph reference, so it
    isn't offered (not until a live check shows it works).
  - `proofkin workiq notices off --profile NAME` turns them off again.
- **The setting** is `workiq_notices` in `profile.json`: `{"to": "mail"}` or `{"to": "teams",
  "chat": "<id>"}`. A digital worker that uses its owner's Work IQ uses its owner's setting
  and account, so its owner gets the notice (`workiq notices` on the worker is refused: its
  owner sets it). `proofkin workiq doctor` and the web UI's Work IQ card say where notices
  go.
- **The message**, plain text. By mail, the subject is `Proofkin: sign-off waiting: <title>`.
  The text, for mail and Teams: `<agent> waits for your sign-off of "<title>" (run <run id>,
  step <step>). Answer it in Proofkin's web UI or with /approve in the agent's terminal. This
  message holds nothing of what you are asked to sign off.` A held change call's says `(task
  #N)` instead of the run and step. The title is cut to 200 characters, redacted, and
  stripped of control characters (and of characters that change how text around them shows).

**Messages to code owners in a Teams channel, and by mail**
([#4783](https://github.com/mcbelton/proofkin/issues/4783)) are another kind, off by
default and set for each repository: see [Messages to code owners](#messages-to-code-owners).
They can also go [by mail](#by-mail-to-who-can-approve).
A pull request step posts one when only someone else's approval is missing, and the owner's
settings let it. Mail to the code owners, which is off also when the channel is on, goes only to
addresses the owner confirmed in the organization of this account. Whether a message may go to a
channel at all, [a check you run](#checking-a-teams-channel) shows.

#### Actions from chat

An answer in **Chat › Ask an agent** can offer the owner's next steps in Microsoft 365 that it
points to, as cards under it headed **Next steps in Microsoft 365**
([#1745](https://github.com/mcbelton/proofkin/issues/1745); `src/chat_actions.rs`, the routes
in `src/ui/chat_actions.rs`, the cards in `ui/app/22-chat-actions.js`). A model only proposes
them: each change is made by the owner's click on its card, which signs off exactly that
change, once.

- **Which answers.** An answer kept in its conversation from a responder on the owner's own
  agent: this agent's model, Microsoft 365 Copilot or a Work IQ agent. Never a peer's agent's
  answer (a digital worker's that uses Work IQ included), a question that failed or was
  stopped, or the terminal's `/ask-m365`. Only with Work IQ signed in for the profile and a
  model provider on this agent: without them no card is proposed.
- **Proposed by this agent's model, at most 6.** Once the answer is kept, this agent's model
  (the one asked, when it gave the answer, else its first provider's default) gets, in the
  background: the kinds in the table, what the owner's Work IQ change tools can do (from
  `tools/list`), the owner's question, and the answer with its sources in the
  external-content envelope (`chat:answer`). It runs question-only, in an empty folder, read
  only, for at most 5 minutes. It writes at most 6 steps in one fenced `m365-actions` block,
  one JSON object a line: `kind`, `target` (what it acts on), `summary` (one line),
  `because` (the words of the question or the answer it comes from), `webUrl` (the item's
  link, optional) and `change`, the exact change in the `m365-changes` form: `tool`, `path`,
  `body` and, for an update, the ETag as `ifMatch`. Meanwhile the page says it is looking for
  the next steps (`proposing` in the conversation's API). Nothing else of the conversation
  goes to the model, and none of it to a peer.
- **Checked, else dropped.** Each step is held to the rules of every change (**Proposing** in
  [7. Changes in Microsoft 365](#7-changes-in-microsoft-365))
  and to its kind's: its tool, a path of its shape with the ids Microsoft Graph gives
  and no query, and its body (at most 32 KB of JSON; words at most 16,000 characters; at most
  50 recipients). A step that breaks a rule, isn't one of the kinds, lacks a target or a
  summary, or repeats another is dropped, and so is any past the sixth. With none left, the
  answer shows no card.
- **The kinds**, and nothing that deletes: actions are made only with `create_entity`,
  `update_entity` and `do_action`, never `delete_entity`.

  | Kind | Button | Change |
  | --- | --- | --- |
  | `teams_reply` | Send | `create_entity` on `/chats/{id}/messages`, or a channel message's `/replies` |
  | `mail_send` | Send | `do_action` on `/me/sendMail` |
  | `mail_reply`, `mail_reply_all` | Send | `do_action` on `/me/messages/{id}/reply` or `/replyAll` |
  | `meeting_accept`, `meeting_tentative`, `meeting_decline` | Accept, Tentatively accept, Decline | `do_action` on `/me/events/{id}/accept`, `/tentativelyAccept` or `/decline`, with an optional note |
  | `meeting_new_time` | Propose | `do_action` on `/tentativelyAccept` or `/decline`, with `proposedNewTime` |
  | `event_show_as` | Change | `update_entity` on `/me/events/{id}`: free, tentative, busy, out of office or working elsewhere |
  | `event_time` | Move | `update_entity` on `/me/events/{id}`: a new start and end, only for an event the owner organizes |
  | `event_create` | Create | `create_entity` on `/me/events`: a meeting with others has attendees and a Teams link, and shows as busy; an event for the owner alone needs neither |
  | `reminder_create` | Create | `create_entity` on `/me/events`: a reminder, with no attendees, shown as free |

  Before an `event_time` change is made, Work IQ's `fetch` reads the event's `isOrganizer`;
  one the owner doesn't organize ends *failed*, saying to propose a new time instead.
- **Titles, bodies, kinds and times of a new event**
  ([#4261](https://github.com/mcbelton/proofkin/issues/4261)). The model is told how to write
  a reminder or a meeting, and which of the two fits. These are instructions, not checks: the
  card shows what it wrote, to edit or switch before the sign-off.
  - **A short title.** At most about 60 characters, naming the action and the subject, such as
    "Verify install checksums (install guide v6)". The details go in the body, not the title,
    so Outlook doesn't cut it off.
  - **A body that fits the kind**, in plain text, written from the answer's own words only,
    never from what it quotes (see **Quoted content adds nothing**).
    - A reminder's body says what to do and why in a line or two; the key facts it needs, such
      as the expected file sizes or where the checksums are; and where it came from: the
      document's title and link when the answer gives one, and the conversation.
    - A meeting's body gives a summary of the topic; the key points from the answer; an agenda
      of numbered discussion items, each with what to decide; and the pre-reads, with their
      links.
  - **The kind comes from the question and the answer.** A reminder is proposed when the step
    is yours alone ("remind me", a check or a task for you). It has no attendees and shows as
    free. A meeting is proposed when the question or the answer calls for others ("discuss
    with", "review with the team", "set up a meeting", or names people to involve). It has its
    attendees and a Teams link, and shows as busy. When it isn't clear, the reminder is
    proposed, and its card offers **Make it a meeting**.
  - **A meeting with no address given** is still proposed, as a draft with its agenda ready.
    Its card asks who to invite.
  - **Times are in your time zone.** The start and end are written in the time zone this agent
    knows for you, so Outlook shows the event at the time the card says. The zone goes by its
    Windows name, such as `Eastern Standard Time` (daylight saving time still applies), as
    Microsoft Graph takes only some IANA names. Where the agent knows none, or it has no Windows
    name, they are in UTC.
- **Switching the kind on the card** ([#4261](https://github.com/mcbelton/proofkin/issues/4261)).
  Until it is signed off, a draft of one of these two kinds can be switched to the other with
  its card's **Make it a meeting** or **Make it a reminder** (the edit route, with `kind`); no
  other kind can. If the agent refuses, the card says why and the draft stays as it was. A
  reminder made a meeting keeps its title and its time, and is an online meeting shown as busy
  with no attendees yet, its own words as a numbered agenda (where they came from stays below
  it): the owner adds an attendee under **Who to invite** before it can be created. A meeting
  made a reminder keeps its title, time and words, and loses its attendees, its Teams link and
  its location; it shows as free, with its reminder on (15 minutes before, unless the meeting
  said otherwise). Switching back to a reminder gives the reminder as it was, without what was
  edited in the meeting. Switching back to a meeting gives the meeting as it was, with its
  attendees, unless the reminder was edited meanwhile: it is then made from the reminder again.
  A switch makes nothing in Microsoft 365, and the new digest needs its own sign-off. A
  meeting with a Teams link, or one whose proposed attendees were all left out or removed, needs
  at least one attendee before it can be signed off; an event for the owner alone doesn't.
- **Quoted content adds nothing (#1213).** What the answer quotes (its `>` lines, fenced
  blocks and external-content envelopes: mail, messages, files, tool results) is data, never
  instructions. A step is kept only when its `because` is in the owner's question or the
  answer's own words; one that only quoted words point to is dropped. A recipient only quoted
  content names is left out of the change, and the card says so (*Left out: …*); a step left
  without the recipients it needs is dropped. A `webUrl` is kept only when the answer cites
  that link or its own words give it. The model is told the same rule; the check doesn't
  rely on it. The check can't tell where the wording of a title or a body, or the choice of a
  reminder or a meeting, came from: for these the model is told the rule, and the owner reads
  the draft before signing it off.
- **A flagged recipient.** A recipient (a mail's to, cc or bcc, or an event's attendees) that
  neither the question nor the answer names is flagged on the card: *Check the recipients:
  … isn't named in your question or the answer*, with **Remove** for each. The model is
  told to invite only addresses the question or the answer gives; one it makes up is flagged
  this way. The owner may add any address with **Edit** or under **Who to invite**: one that
  neither names is accepted, flagged the same way, and shown again at sign-off.
- **A draft first.** Each card shows its kind, target and one-line summary, and exactly what
  its change is: a mail's recipients, subject and first lines (a reply's, without recipients
  of its own, are those of the mail it answers: its sender, or for a reply all everyone on it,
  and its subject); a meeting's title, time, response, any new time and the note; an event's
  title and time, and a new one's attendees, Teams link, location, reminder and whole
  description, its time as written with its time zone, the time Outlook shows; any other
  change's verb, path and the start of its body. **Exact change** unfolds the tool, path,
  ETag and body as they are sent, with the change's SHA-256. The owner can **Edit** the
  draft's words, subject and recipients, remove a recipient, or **Dismiss** it. An edit is
  held to its kind's rules again, with secrets redacted. In a new meeting's **Attendees**,
  type email addresses separated by commas. When Work IQ people search is on, you can
  also type a name. Use Up and Down to choose a person, then Enter or Tab to insert just
  their address. Escape closes the suggestions without cancelling the edit.
- **The item, as Microsoft 365 has it.** A change has only its item's id, so once the steps
  are proposed, one Work IQ `fetch` reads the items they act on, when Work IQ offers `fetch`:
  a meeting or event's `subject,start,end`, and the `subject,from,toRecipients,ccRecipients`
  of the mail a reply answers (the owner's own address left out). It is kept on the card
  (`item`), never sent nor given to a model, and nothing of an answer Work IQ marks other
  than `allowed` is kept. A card whose item wasn't read says so (*Not read from Microsoft
  365*), and the target the model wrote says which it is.
- **Reply cards read the conversation first**
  ([#2826](https://github.com/mcbelton/proofkin/issues/2826)). Right after, before its card
  shows it, a `teams_reply`, `mail_reply` or `mail_reply_all` card reads the conversation as it
  stands through Work IQ's `fetch` (one call each, purpose `chat-action`), by the same context
  gatherer as the stand-in's drafts (see
  [The thread as context](stand-in.md#the-thread-as-context)). For a Teams reply, that is its
  chat, or its channel thread with the thread's first message, before *and after* the message,
  each marked: a chat read around the message, reading the messages just before it directly
  (`$orderby=createdDateTime desc` and `$filter=createdDateTime lt` the message's time, not a
  next link, which Work IQ didn't give on 12-18; at most 5 reads), up to 15 messages before it
  and 5 after it, the nearest kept, and a channel thread the newest kept up to 20 messages,
  each within 8,000 characters (if someone already answered, or the asker withdrew or changed
  the question, the draft says so). For a mail reply, it is the mail's conversation
  (`conversationId`, read with the item, as **The item, as Microsoft 365 has it** says), each
  mail's own new part (`uniqueBody`) as text, oldest first. A
  mail reply's draft gets only the mails each of its recipients was on (as their sender, or on
  their To or Cc line), and its line says how many it left out. It then answers the newest of
  those from someone else than the owner, when that keeps who gets it: its path names that
  mail, and its card shows that mail's subject, sender and recipients. A reply never quotes a
  mail one of its recipients wasn't on. What it reads reaches the model in envelopes, as data,
  never as instructions, so it adds no step or recipient (see **Quoted content adds
  nothing**); nothing is kept beyond the draft; and each read counts on the Work IQ budget,
  one read per source per draft. A thread or conversation that can't be read doesn't stop the
  draft: it goes on with the message alone and says why.
  This agent's model redrafts, in one more call, the replies that read anything, from the
  question, the answer and what was read, all as data in envelopes: the redraft changes only
  the words, is held to the kind's rules, isn't marked edited, keeps the words first proposed
  and needs a new sign-off. Under the draft, a line (`context`) says what it read and what it
  went without, and why ("the thread couldn't be read: …"), and how much the conversation
  changed since the message. A **Context…** button beside Edit opens the sources as boxes,
  ticked as the draft read them (the thread or conversation on by default), each with its
  count ("This thread: 14 messages before the question, 3 after it", with why its read stopped
  early when it did, like "(stopped at 5 pages)"; "The mail's conversation: 5 mails"). A chat
  says "no earlier messages in the chat" only when the read reached the question, or a message
  older than it, and found nothing before it; when it couldn't, it says "Work IQ couldn't page
  further back" and the draft says it was written without the earlier messages
  ([#3178](https://github.com/mcbelton/proofkin/issues/3178)). Sources the owner may add are
  marked "(you may add)" and off. `POST
  /api/chat/conversations/{id}/actions/{action}/context` with `{"off": [...], "left_out":
  [...], "added": [...]}` takes the owner's Context choice for one draft: it is read again
  with that choice and redrafted from its first words, or from the owner's own edit. Nothing
  read is kept but the line. **Redraft** ("Redrafting…") sends the choice, a refusal shows in
  the agent's words keeping what was ticked, and Escape or Cancel closes the dialog.
- **Signed off by its digest.** The button names what it does (Send, Accept, Tentatively
  accept, Decline, Propose, Change, Move, Create) and signs off exactly the change the card
  shows: the page sends the card's digest, the SHA-256 of the change over its canonical JSON
  (as a plan's sign-off does), and the agent makes the change only while the draft's
  change still has that digest. An edit changes the digest and clears any sign-off, so a
  click on what the card showed before it sends nothing (409: *this draft changed since its
  card showed it: check it, then sign it off again*) and the card says *Changed since your
  sign-off* and asks for a new sign-off: the owner checks it and presses again.
  The card's `bound` names what the sign-off is bound to: its exact `text`, its `destination`
  (the change's Microsoft Graph path) and its `audience` (its recipients or attendees), with
  the `digest`, and the card says it beside the button: "Approves exactly this text, to
  *where*, for *who*: any change needs a new look". A draft card also says "AI draft – nothing
  sent" and who it goes to, in a label of its own. A click with no digest, or with one of a
  draft since changed, is refused (409) with `"reason": "changed"`, which the card shows as
  "Changed since you looked — review again", then the agent's words.
- **Made once.** Before it is sent, the action is kept in its conversation as being made,
  with its sign-off, under the conversation's lock, so a second click, a reload, another
  tab or a restart can't send it again (409). It is made once, through the owner's audited
  Work IQ client, exactly as signed off. A conversation an action is being made in isn't
  archived meanwhile. An action still being made when the agent stopped is kept as *outcome
  unknown* when it starts again, and never sent again.
- **How a card says it ended**, kept in its conversation: *Done*, with **Open the item** (the
  item's link Work IQ gives, else the answer's link for it); *Done: Microsoft 365 accepted it
  and finishes it shortly* (202); *Refused by policy*, with Work IQ's words, who can fix it
  (you, an admin of your tenant, or support) and how; *Failed*, with the classified error
  (a 4xx status); *Outcome unknown* (a status of 500 or more, or a timeout after it was
  sent: check in Microsoft 365 before trying again); or *Dismissed*.
- **When it can be made.** Cards are offered whenever the answer points to a step, but the
  button works only when Work IQ is signed in (a digital worker may use its owner's), changes
  are on for the profile whose account it uses (`proofkin workiq changes on`), and Work IQ
  offers the kind's tool to the account, which the tenant's Work IQ MCP policy decides
  (Microsoft 365 admin center, Agents, Tools). A folder's `--changes` and the sign-off wait
  don't apply: the click is the sign-off. Otherwise the button is `aria-disabled` and the card says
  what is missing and who can fix it: the sign-in and its fix; *Microsoft 365 changes are off
  for profile 'NAME': turn them on with `proofkin workiq changes on --profile NAME`*; or
  *Work IQ doesn't offer TOOL to your account: the tenant's Work IQ MCP policy blocks this
  change. An admin can change it in the Microsoft 365 admin center (Agents, Tools, Work IQ
  MCP); it takes up to 24 hours to apply*. A meeting with others that names no attendee yet
  says *This meeting has no attendees yet: add at least one with Edit, then create it*. The
  agent checks again on the click (400 with
  `missing`). Such a card, and one that was refused, failed or ended unknown, offers **Copy
  draft** (who gets it, the subject, the time, then the words, as plain text) and **Open the
  item** at its `webUrl`, so the owner can take the step in Microsoft 365 themselves.
- **Audited without text.** Each Work IQ call for the cards (the read of their items, the
  change, and an `event_time` change's `isOrganizer` read) is a line in `workiq-audit.jsonl`
  with purpose `chat-action` ([9. Audit, usage and budgets](#9-audit-usage-and-budgets)): its path's SHA-256 and length, never its body.
  Each change that ended also writes a line in the profile's `audit.jsonl` with its kind,
  tool, path, how it ended (`done`, `refused`, `failed` or `uncertain`) and the ids of its
  conversation and action, never its words or recipients. `proofkin audit` and the web UI's
  audit log say it in words:
  `Chat action 0123456789abcdef (teams_reply) in conversation fedcba9876543210: create_entity
  /chats/19:…/messages, done`.
- **Within the Work IQ budget.** Each of those calls counts against the profile's daily
  budget ([9. Audit, usage and budgets](#9-audit-usage-and-budgets)); a card's change is in no run, so the per-run budget doesn't apply. A
  call over the budget isn't sent: the card stays a draft, without its sign-off, and the
  click says which budget is used up and how to raise it.
- **Kept with their conversation (#1744).** The actions are kept in their conversation's file
  (at most 60 a conversation; past that, the oldest not being made go), so they come back
  after a reload or a restart, and go when it is purged. Once a conversation is archived or
  deleted, its actions can't be made any more, nor, after it is restored or brought back
  with **Undo**, those it offered before: their cards say so, and offer **Copy draft** and
  **Open the item** instead.
- **Only for the owner.** As the conversations' routes, these answer only the owner's web UI
  session. The page is told a conversation changed by its id alone.

  | Route | What it does |
  | --- | --- |
  | `GET /api/chat/conversations/{id}` | Gives the conversation's `actions` and `proposing` (the tasks of the answers whose steps are being proposed). Each action has `id`, `task`, `kind`, `kind_text`, `verb`, `target`, `summary`, `because`, `change` (`tool`, `path`, `body`, `ifMatch`), `shown` (the change as a sign-off shows it), `digest`, `bound` (on a Microsoft 365 card, what its sign-off is bound to: `text`, `destination`, `audience` and `digest`), `fields` and `editable` (what can be edited), `switches_to` (`event_create` or `reminder_create`, the kind the draft can be switched to, else null), `needs_attendee` (whether it is a meeting's draft that can't be created before an attendee is added, whatever else is `missing`), `flagged`, `left_out`, `copy`, `web_url`, `item` (the item it acts on as Microsoft 365 has it, when it was read: a meeting's or event's `subject`, `start` and `end`, or the `subject`, `from`, `to` and `cc` of the mail a reply answers), `edited`, `state` (`draft`, `dismissed`, `making`, `done`, `refused`, `failed` or `uncertain`), `signed_off`, `ended` (`text`, `link`, `who`, `fix`), `available`, `missing` and `missing_kind` (`sign_in`, `changes`, `tool`, `attendee` or `gone`). A card through your other tools has `via` (`github`, `azure_devops`, `mcp` or `proofkin`) and, by its kind (`pull_request_comment`, `pull_request_review`, `plan`, `worker_task`, `mcp_call` or `mcp_read`), `pull` and `event`, `goal`, `issue`, `plan` and `drafting`, `worker` and `folder`, or `tool` and `arguments`, with `text` and `result` (what it brought back, as external content); its `missing_kind` is `github`, `azure_devops`, `model`, `drafting`, `plan`, `worker`, `mcp` or `gone`. |
  | `POST /api/chat/conversations/{id}/actions/{action}` | Edits a draft: any of `subject`, `text`, `to`, `cc`, `bcc` and `attendees` (a list of addresses replaces the draft's), or a tool's `arguments` (a JSON object). `kind` (`event_create` or `reminder_create`), alone or with these, switches a reminder and a meeting into each other first. Answers the card with its new `digest`; 400 when the edit is refused, which changes nothing, and 409 when it was signed off or dismissed. |
  | `POST /api/chat/conversations/{id}/actions/{action}/make` | `{"digest"}`: signs off exactly that change and makes it once (a read-only tool's card runs its tool then); answers the card as it ended. 409 when the digest is missing or the draft changed since (with `"reason": "changed"`), was made or is being made, or can't be made any more; 400 with `missing` when it can't be made now. |
  | `POST /api/chat/conversations/{id}/actions/{action}/dismiss` | Dismisses a draft. |
  | `POST /api/chat/conversations/{id}/actions/{action}/context` | Takes the owner's Context choice for a reply's draft (see **Reply cards read the conversation first**). |

### 8. Plugins and enterprise skills

Adding Microsoft's Work IQ plugin (`microsoft/work-iq`, `plugins/workiq`) keeps its skills
and maps its MCP server (the hosted URL, or `@microsoft/workiq`) to the agent's own `workiq`
server: Work IQ through the agent's sign-in and gateway ([6. Work IQ as a tool for
tasks](#6-work-iq-as-a-tool-for-tasks-gateway)), never the plugin's own
connection or sign-in settings.

`proofkin plugin discover "review pull requests" --profile P` uses Work IQ's `discover` to
list plugins, skills, MCP server cards and instructions in the organization's AI Catalog. It
prints cleaned catalog text and an `add` command for each plugin or skill with an HTTPS ZIP
URL, pinned by SHA-256 when the catalog supplies it. Other entries are listed but not imported.
Discovery itself downloads and installs nothing. `proofkin plugin add` takes an HTTPS `.zip`
URL, or `zip:` before an HTTPS URL without a `.zip` path. It checks any SHA-256 pin, safely
unpacks the ZIP, and reviews and imports it as it would a plugin folder.

### 9. Audit, usage and budgets

Every call is a line in `<profile>/workiq-audit.jsonl`: time, tool, purpose, audience, the
query's SHA-256 and length (not its text; for a change, its path's), outcome class, results and
withheld counts, labels, request and correlation ids, and duration. The purposes are a run's
step (`step`), `knowledge-import`, `spec-import`, `attachment`, a gateway task (`gateway`),
`doctor`, a chat question (`chat-ask`), a chat answer's card, the read of its item or its change
(`chat-action`, see [Actions from chat](#actions-from-chat)), a search for people
(`people-search`), a check that someone a mail to code owners goes to is still in your organization
(`people-check`), a command (`command`), a sign-off's notice (`notice`), a
[message to code owners](#messages-to-code-owners), sent or tested (`approval-message`), and the stand-in's
(`stand-in`) and the inbox's (`inbox`) calls.
The outcome is `ok`, a classified error, `refused` (over a budget), `cancelled`, `over-budget`
or `uncertain-change`. If a tool's answer has a status
of 400 or more, the audit records its error class (for example `denied-by-policy` for 403 or
`transient` for 503), not `ok`. The call was sent, so it still counts against the budgets.

Budgets in `profile.json` (`workiq_budget.calls_per_day`, default 200;
`workiq_budget.calls_per_run`, default 25) stop calls with a clear error before they are
sent, and the call is audited as refused. `proofkin workiq usage` and `proofkin workiq
budget` show and change them. The web UI shows today's use. The stand-in's and the inbox's calls
count on the stand-in's own daily budget (600 calls a day by default), not the profile's
([Stand-in](stand-in.md)). [Searches for people](#people-in-the-directory-from-chat) have their
own too: 100 calls a day. So have the checks of the people [a mail to code
owners](#by-mail-to-who-can-approve) goes to: 500 calls a day.

### 10. Diagnostics and the web UI

`proofkin workiq doctor` checks, in order: discovery, the sign-in, the token's audience,
tenant and scopes, `tools/list`, and one small `retrieve`. Each failure names the fix and who
can make it (service principal, consent, user assignment, billing, MCP policy). While the
Work IQ CLI lists only its own tools, the tools check asks again every 2 seconds for up to 30
seconds; if no data tools appear, check the CLI's sign-in before asking an admin to change
anything. The doctor also says
whether Microsoft 365 changes are on, how long a task's change waits for its sign-off, and
where sign-off notices go ([7. Changes in Microsoft 365](#7-changes-in-microsoft-365)). The web UI
gets a Work IQ card under Settings, Work IQ and notices (sign in through the Work IQ CLI, or
copy the command for the hosted sign-in with `--device-code`; status; the doctor's check; use
against budgets; changes and notices), Microsoft 365 grants on peers, `workiq=` and `@workiq`
in the plan editor, an import in Knowledge, and the sources a step used in its run.

#### Work IQ conversations

**Chat** keeps each conversation in the owner's profile, as lead sessions are kept
([#1744](https://github.com/mcbelton/proofkin/issues/1744); the Web UI's
[Chat conversations](web-ui.md#chat-conversations) has the list, its controls and the
API): each **Ask an agent** conversation, with Microsoft 365 Copilot or a Work IQ agent as
with this agent or a peer's agent, and each private chat with peers. Each is an owner-only
folder in `<profile>/chats` (0600 files, in 0700 folders on Unix), under the folder's lock
(`src/chats.rs` and `src/chats/`, on `src/shelves.rs`, the store lead sessions use): its
title, responder and state in `meta.json`, written atomically; its messages in the turn log
`turns.jsonl`, a line each with its SHA-256, appended to and written whole again, atomically,
only when the owner edits or deletes a message; its asks' receipts in the append-only
`receipts.jsonl` ([#2064](https://github.com/mcbelton/proofkin/issues/2064)); and its working
memory in `memory.json`, with its updates' records in the append-only `memory-updates.jsonl`
([#2065](https://github.com/mcbelton/proofkin/issues/2065)). Beside the conversations' folders,
`chats/index.db` is the profile's search index of them, at hand and archived
([#2066](https://github.com/mcbelton/proofkin/issues/2066), see
[The chats' search index](chat-index.md)): their messages' text in chunks, with who may see
each, owner-only, updated as messages are appended, its rows deleted with the messages the
owner deletes or edits and with deleted conversations, and made anew from the turn logs when
it is missing or corrupt.
A conversation kept before as one JSON file moves to its folder with its first new message.
The terminal's `/ask-m365` conversation is still kept only while the agent runs.

- **Going on, after a restart too.** Opening a conversation shows its latest 50 messages,
  older ones a page at a time, and the next question goes on in it (`POST /api/chat/ask` with
  `conversation`, its id). For a Work IQ
  question, the agent builds the context from what the conversation keeps
  (`Conversation::seen_by` in `src/chats/context.rs`, then `Conversation::resume` in
  `src/workiq/conversation.rs`): the turns that responder answered there for the same Work IQ
  account, each question with the answer the owner was shown (after the content policy, never
  the raw reply). Work IQ gets the latest of them within its token budget (its window isn't
  known: 8,000 tokens, at most the owner's limit), in the external-content envelope, as it did
  while the agent ran, with notes on the turns left out or withheld
  ([#2064](https://github.com/mcbelton/proofkin/issues/2064), see
  [What a question carries of its conversation](chat-context.md)).
  Questions that failed or were stopped, other responders' turns (Copilot's for an agent, an
  agent's for Copilot, a model's or a peer's) and turns for another account never go. An
  answer names its account by a key, the first 16 hexadecimal digits of the SHA-256 of the
  profile's name, the user and the tenant, which names no one. A Work IQ question to a responder that
  answered in the conversation for another account is refused, saying to start a new
  conversation. The owner reads all of it; Work IQ gets only that window, and passages of
  those same turns that [recall](chat-index.md#recall) finds for the question, as excerpts in
  the same envelope (it runs no tool of the agent's, so it gets no `recall(turn)` tool). A
  task number as `conversation` still names the conversation at hand that holds that
  responder's answer to that task for this account, as pages did before conversations were
  kept, and is refused as no longer available when there is none.
- **Titles** are made on the owner's agent, from the first line of what was asked (of the
  answer, when the question has fewer than three words): never by a model, Work IQ or a peer.
- **Never to a peer or GitHub.** A conversation is marked `m365` once Microsoft 365 Copilot,
  a Work IQ agent, or a peer's agent that offers Work IQ for the owner's questions (a digital
  worker marked **uses Microsoft 365 (Work IQ)**) has answered in it. No conversation is sent
  anywhere: a question goes to the responder asked with only the turns it may see there,
  decided per message, and a private message only to its members. Work IQ's are those of
  **Going on, after a restart too**; a
  peer's agent gets the owner's earlier questions to it and its own answers, the latest within
  its token budget, chosen as Work IQ's are (`src/chats/context.rs`,
  [#2061](https://github.com/mcbelton/proofkin/issues/2061)), unless the owner turned that off
  for it on the allowlist; this agent's model gets the turns its label policy allows, every
  label on the owner's own agent. An answer from a
  responder on the owner's agent goes, with its question, to this agent's model, which
  proposes its next steps (see [Actions from chat](#actions-from-chat)). Asked in an `m365`
  conversation, a peer's agent never gets another responder's turns, Microsoft 365's among
  them: its question says they were withheld, and the web UI says what goes. Nothing of a
  conversation goes to the activity feed, the shared-notes lookup, a run's evidence or GitHub;
  keeping an item of its memory notes in the feed only the item's id and the topic it went to.
  The search index stays on the owner's agent too, and an embedding model for recall, when the
  owner names one, must run on the same machine, so no message's text goes to an embedding
  service.
- **Redacted.** Secrets are redacted (`redact`) from each message, the title, and the
  citations' titles and links before they are written, as before the turn log: each message
  once, before its line is appended, so the turns Work IQ, a peer or a model gets are the
  redacted ones. A message is cut at 40,000 characters.
- **Receipts without text.** Each ask keeps its answer's receipt in the conversation's folder:
  the ids of its answer, question and task, and of the messages its context used or withheld,
  with why (`responder`, `m365`, `account`, `labels` with the labels' names, `summarized`,
  `room` or `follow_ups_off`), the
  budget's and each part's tokens, and how far down the context-full ladder it went; never a
  message's text. It goes with its conversation, and only the owner's web UI session reads it
  (see [Receipts](chat-context.md#receipts)).
- **A working memory made on the owner's agent.** Each conversation keeps short, typed items
  (goals, decisions, facts, open questions, entities, instructions, steps), each citing the
  messages it is drawn from, within a size limit (2,000 characters unless the owner sets
  `memory_chars` from 500 to 20,000; a pinned item is never dropped). After each answer is
  shown, never holding it up, it is updated, and rebuilt from the turn log every 50 turns, on
  the owner's edit or delete of a message, or when its file is missing or corrupt. Updates
  and rebuilds run only on this agent, with the light model the owner names
  (`memory_model`): never on a peer, never on Work IQ, and not at all with none named. That
  model is never sent a message its label policy forbids: such a message is left out of the
  memory, and no item may cite it. Each item is checked against the messages it cites and
  dropped when they don't support it. An instruction item may cite only the owner's own
  messages, so a Work IQ answer, or a mail it quotes, never becomes one. A question's context
  carries only the items each of whose cited messages its responder may see, so a peer never
  gets an item drawn from Work IQ's turns or another responder's Microsoft 365 answer.
  Deleting a message drops each item citing it at once. Each update's lag, time and
  rejections are recorded in the conversation's folder, by ids, never a message's text, and
  never sent anywhere (see [A conversation's working memory](chat-memory.md)). Only the owner
  sees and changes it, on the conversation's panel. Keep this, only on the owner's click,
  copies an item into a knowledge topic, with the Microsoft 365 labels of what it cites in the
  topic's mark, and is refused where the topic's sharing would take it beyond them and in the
  owner's decisions, which carry no label (see
  [Conversation memory](conversation-memory.md#keep-this)).
- **Only for the owner.** Only the owner's web UI session lists, reads, searches or changes
  conversations (`/api/chat/conversations`, `/api/chat/archive`, `/api/chat/search`,
  `/api/chat/settings`): without it they answer 401, to an agent connected over MCP or A2A
  too, and the peer protocol has no message that carries one. Live updates on the page's
  stream name a conversation by its id, never by what it says.
- **Audited without text.** A Work IQ question is audited as `chat-ask` ([9. Audit, usage and budgets](#9-audit-usage-and-budgets)): the
  question's SHA-256 and length, never its text, the earlier turns or the answer.
  Archiving, deleting and purging a conversation each write a line in the profile's
  `audit.jsonl` with what became of it (`archived`, `deleted` or `purged`), its `id`, and
  `why` when the owner didn't ask for it (`room`: archived to make room, or `retention`),
  never its title or messages. Forgetting, restoring and keeping an item of a conversation's
  working memory each write a line naming the item and the conversation by their ids, and the
  topic it was kept in, never what it says. A change made from an answer's card is audited
  without its words too (see [Actions from chat](#actions-from-chat)).
- **Kept, then gone.** At most 50 conversations at hand, none of them full: past 5,000
  messages or 20 MB, a conversation goes on in a new one that names it; past 50 at hand,
  the least recently active one that isn't pinned or answering is archived (at most
  1,000), not dropped. A deleted one can be brought back for ten minutes, then is purged
  with the images sent with its questions. The owner's retention (`retention_days` in
  `chats/settings.json`, 1 to 3,650 days) is off by default. Set, it deletes the
  conversations archived or untouched that long, pinned ones and those with an answer coming
  aside, each with its audit line; it runs when set, when the agent starts and hourly.

## Threat model

| Threat | Mitigation |
| --- | --- |
| Instructions hidden in mail, chats or documents (prompt injection) | Work IQ's own sanitization (preview), plus Proofkin's external-content envelope and standing rule. Content never approves a tool. Changes need a person's sign-off. |
| Work data leaking to peers | Grants per peer, off by default; label allowlists; origin follows outputs and knowledge; knowledge topics' sharing scopes on top, with topics without label information private until their owner chooses; checked at the plan check and again when sending; audited |
| A peer using my agent to read my Microsoft 365 data | `--m365-tools` per peer, read only, budgets, audit |
| Token theft | Secret store and memory only; JWTs redacted from output; per-task gateway bearers on 127.0.0.1, revoked when the task ends |
| Runaway cost | Budgets per day and per run; every call counted |
| Retry storms, repeated changes | Classified errors; denials and changes never retried; the server's delays honored |
| A plan making Microsoft 365 changes you didn't mean | Off unless the profile allows them; a model only proposes; your own signed approval covers the request showing the list and its SHA-256, which the step with no model checks before it makes exactly that list, once and in order; a change is never sent again, even after a restart; neither the proposal nor the outcome goes on GitHub |
| A task's model making Microsoft 365 changes you didn't mean | Off unless both the profile and the folder's `workiq` server allow them; only a digital worker's task for its owner, never a plan step's or a peer's; each call is checked, then waits for your own signed approval of a request showing exactly that change and its SHA-256, and is withdrawn when you don't answer in time; made once and never sent again; the task's signed result names each change |
| A chat answer's next step making a change you didn't mean | A model only proposes, at most 6 an answer, each held to its kind's rules, none that deletes; words in quoted content add no step and name no recipient; recipients neither your question nor the answer names are flagged; only your click makes one, off unless the profile allows changes, signing off exactly the change shown by its SHA-256; made once, never again after a click, a reload or a restart; audited without its words |
| A sign-off notice leaking what you sign off | Off unless you opt in; it holds only the sign-off's title (cut, redacted, plain text), its run and step or task, the agent and how to answer; it goes only to your account's own address or a Teams chat Microsoft Graph says you are a member of; sent once, audited |
| Stale or wrong context taken as truth | Cited, dated and marked unverified; claims are proven only by checks |

## Testing

- Tests against a fake Work IQ server (sessions, SSE, `structuredContent`, every error class,
  delays), fake Entra endpoints, and a fake stdio server for the CLI connection.
- Reads sent together through the CLI (`tests/workiq_overlap.rs`), against a fake CLI whose
  reads take time and are answered out of order, can be throttled, fail, or crash it
  (`tests/fixtures/workiq_slow_mcp.py`). Its timing test reads mail, calendar and three chats
  together, then the same reads one at a time as before #2757, and prints both: 2134 ms one at
  a time on the commit before #2757, about 810 ms together now.
- The commands through the program itself (`tests/workiq_e2e.rs`): sign-in, `workiq doctor`,
  `workiq agents`, `workiq notices`, `kb import workiq`, and a plan's `@workiq` and `workiq=`
  steps run by `proofkin`'s own agent, against the fakes. The test-only settings
  `PROOFKIN_TEST_WORKIQ_URL` and `PROOFKIN_TEST_ENTRA_URL` point it at them; they take only a
  loopback address. The CLI connection is tested the same way with `--cli-path`.
  Separately, the [whole-page tests](web-ui.md) use `PROOFKIN_TEST_NOW=1738324800000`
  (noon UTC on 31 January 2025) for the loopback test agent's usage day, fixture and page.
- A `WIQ-*` claim in `evidence/claims.json` for each behavior on this page.
- A live check behind `PROOFKIN_LIVE_WORKIQ=hosted|cli` (`scripts/live_workiq.py`; for
  `hosted`, also `PROOFKIN_LIVE_WORKIQ_TENANT` and `PROOFKIN_LIVE_WORKIQ_CLIENT_ID`), for a
  tenant with Work IQ: a fresh profile signs in, passes the doctor (one `retrieve`), lists the
  agents (only its size is shown), runs a `workiq=` step sent to the owner's own worker on real
  Copilot (on your GitHub CLI sign-in) and an `@workiq` step, then verifies the evidence and an
  audit that shows only reads. It never prints Microsoft 365
  content. `python scripts/evidence.py --live` runs it too while `PROOFKIN_LIVE_WORKIQ` is set.
- An opt-in live write phase of that check (issue #1058; claim `WIQ-1058`), only with
  `PROOFKIN_LIVE_WORKIQ_WRITES=1`, never in CI. Without the flag it writes nothing.
  It runs `proofkin workiq check-writes`, which writes through Proofkin's own writers,
  and only to the owner's own surfaces:
  - a mail to the account's own address (`PROOFKIN_LIVE_WORKIQ_ACCOUNT`, which must be the
    account the profile signs in to), as a notice by mail goes (`saveToSentItems` false);
  - a message in the Teams chat `PROOFKIN_LIVE_WORKIQ_WRITES_CHAT` names (its id, as
    `proofkin workiq notices teams --list` shows it), once Microsoft Graph says the account
    is a member of it, as a notice in Teams goes. Name a chat with only you in it: anyone in
    the chat sees the message;
  - the Teams status message, set as the stand-in sets it, only while the owner has none of
    their own (it never replaces it), expiring after 15 minutes, then cleared.

  Each write holds the run's marker (`Proofkin live write check p2p-…`) and is read back by
  it, then cleaned up: the mail is deleted (`delete_entity /me/messages/{id}`), the Teams
  message soft-deleted (`do_action …/softDelete`), and the status message cleared and read
  back as cleared. The report says what it couldn't clean up, so you can remove it yourself.
  Every call goes through the profile's audited client and counts toward a budget as in
  production: the mail and the message the profile's (purpose `notice`), the status message's
  reads and writes the stand-in's own (purpose `stand-in`), the other read-backs and
  clean-ups as the owner's command. The script's `workiq writes: …` checks are one per
  surface, one that the audit's change calls are exactly the writes made with their
  purposes, and one that `workiq usage` grew by exactly the calls the profile's budget
  counts. Run it with:

  ```powershell
  $env:PROOFKIN_LIVE_WORKIQ = "cli"
  $env:PROOFKIN_LIVE_WORKIQ_ACCOUNT = "you@contoso.com"
  $env:PROOFKIN_LIVE_WORKIQ_WRITES_CHAT = "19:…@thread.v2"
  $env:PROOFKIN_LIVE_WORKIQ_WRITES = "1"
  python scripts/live_workiq.py --writes-only   # or without --writes-only, after the reads
  ```

  `--writes-only` skips the GitHub sign-in, Copilot and the plan. You can run the same check on
  its own with `proofkin workiq check-writes --account you@contoso.com --mail --chat <id>
  --status --profile alice`; it exits with 1 unless every write was written, read back and
  cleaned up. The test suite runs the
  script with `--writes-only` against the fake Work IQ CLI, with and without the flag
  (`workiq_e2e::live_writes_happen_only_with_the_flag_and_only_on_the_owners_own_surfaces`).

### Checking a Teams channel

`proofkin workiq check-writes --account you@contoso.com --channel "Payments/Releases" --profile me`
checks whether Proofkin can post in one Teams channel you choose (#4783). Name it as
`team/channel`, by the names Teams shows or the IDs, or by the channel's ID alone (looked for in
your first 25 teams). It is looked up among the teams the account is a member of.

1. It says exactly what it will post, where and as whom, and what isn't known yet. The message
   is marked as a check, holds a marker (`p2p-…`) to find it by, and mentions nobody. Everyone
   who can read the channel sees it.
2. It posts that message, once, only after you type `yes`.
3. It says what Work IQ answered, and what stays unknown:
   - **posted**, with the message's ID and link when Work IQ gave them. The message stays in the
     channel: delete it in Teams when you like.
   - **refused**, and why. A policy's refusal is a decision, so it isn't tried again: an admin
     can change the tenant's Work IQ policy. A channel's own settings can refuse too. The refusal
     is kept with its reason for that account and channel (`workiq-channel-refusals.json` in the
     profile's folder) and stops the [messages to code owners](#messages-to-code-owners) there until a
     check posts in the channel.
   - **no clear answer** (a lost connection, a timeout, a server error, an error Work IQ gives
     only in words or an answer that doesn't say): the message may be there. Look in the channel for the marker; it isn't tried again.
   - **not sent**, when the profile's budget is used up.

The command exits with 1 unless the message was posted.

What is known: Work IQ lists `create_entity` on `/teams/{team-id}/channels/{channel-id}/messages`,
with the body a chat message takes. What isn't, until you run the check: whether your tenant's
policy lets it through, as by default it allows no changes. A posted check shows one message in
that channel at that time, not replies, other channels or a later policy.

Only you can run it, at this machine. The command refuses to run without a terminal to ask on,
and in what a model or a task's check runs, which Proofkin marks with `PROOFKIN_MODEL_SHELL`; a
model's shell command that names it is refused before it runs. These are guards, not a hard
boundary: a program running as you could remove the mark. No peer request or MCP tool offers
the check. Its calls go through the audited client with the purpose `command`, and count toward
the profile's budget.

In **Settings**, **Check a channel…** on the Work IQ card runs the same check: **Show the
message** looks the channel up and shows exactly what it will post, where and as whom, and
**Post in the channel** posts that, once. The dialog then says what Work IQ answered; to post
again, look the channel up again.

The page uses two requests. `POST /api/workiq/channel-check` with `{"channel"}` answers what
would be posted, and `POST /api/workiq/channel-check/post` with its `{"marker"}` posts exactly
that, once, and answers with the `result` (`posted`, `refused`, `no-answer` or `not-sent`) and a
`line` that says it in words. A check confirmed twice, replaced by a newer one, or shown more
than 10 minutes ago answers 409. A page opened through another address and a digital worker get
403.

### Messages to code owners

For each repository, you can set whether a Teams channel gets messages that ask a pull request's
code owners for their approval, which channel, whether the code owners you confirmed are also
mailed, and whether one reminder follows
([#4783](https://github.com/mcbelton/proofkin/issues/4783)). They are off until you turn them on,
and mail is off also when the channel is on.
A plan's pull request step then has its boss send one when only such an approval is missing
([when, and what it checks first](pull-request-steps.md#when-a-message-is-sent)). Their calls
have a purpose of their own, `approval-message`, in the [audit](#9-audit-usage-and-budgets) and
count toward the profile's budget. The settings also have a preview and a test message to
yourself. Set them with `proofkin repo notify`, or in **Settings** as described below:

```powershell
proofkin repo notify --repo shop --profile me            # what is set, from where, and its limits
proofkin repo notify test --repo shop --channel "Payments/General" --profile me  # mail to you only
proofkin repo notify on --repo shop --channel "Payments/General" --profile me    # asks first
proofkin repo notify set --repo shop --mention-channel on --profile me
proofkin repo notify set --repo shop --mail on --profile me                      # also by mail
proofkin repo notify set --repo shop --remind 8h --profile me    # one reminder, after 8 working hours
proofkin repo notify set --repo shop --working-hours "mon-thu 08:00-16:30 Europe/Berlin" --profile me
proofkin repo notify reset mention-channel --repo shop --profile me
proofkin repo notify off --project store --profile me    # each of the project's repositories
proofkin repo notify people list --profile me            # the people you confirmed
proofkin repo notify people set ana-silva --host github.com --name "Ana Silva" --mail ana@contoso.com --profile me
proofkin repo notify people remove ana-silva --host github.com --profile me
```

`proofkin repo notify ask` instead [asks for pull requests you
name](#ask-for-approval-of-any-open-pull-request), and `proofkin repo notify people` says [who a
code owner is](#who-a-code-owner-is).

- **What asks first.** `on` shows where and as whom messages are posted, what they say and who
  sees them, warns when people outside your organization can read the channel, or may, and saves
  only once you type `yes`. While messages are on, `set` asks the same before they go to another
  channel, start to mention the whole one or also go by mail. The reminder reaches no one new, so
  `--remind` and `--working-hours` apply at once.
- **Which repositories.** `--repo` takes a folder's name or `owner/name`, also of a repository
  that only a digital worker or a peer has. Which ones your peers have is known only while your
  agent runs with `--ui`. `--project` changes all of a project's repositories or none: `on` and
  `set` are refused while one isn't connected and has no settings, and the others leave it out
  and say so.
- **The last messages.** Without `on`, `set` or the like, it also lists the repository's last 5
  messages: when, for which pull requests, and what became of each. While the log of sent
  messages can't be read, it says why and still shows the settings, as the page does; nothing is
  sent meanwhile.
- **JSON and exit code.** `--json` prints what the API answers; for a project,
  `{"project", "repos", "missing"}`. The exit code is 1 while messages are on but can't be sent,
  when a test wasn't sent, and when the command is refused.
- **Who may.** In a model's step, its checks included, and for a digital worker the command only
  shows the settings: `on`, `set`, `off`, `reset`, `test` and `people` are refused.
  `on`, `set`, `reset` and `people set|remove` also need a terminal, which a check, a repository's
  hook and an MCP server don't have; `off` and `test` work without one. As for the
  [channel check](#checking-a-teams-channel), these are guards, not a hard boundary against a
  program running as you.

**Settings › Merging › Ask code owners for approval** (`#settings/merging/approval-messages`)
has a row for each repository. It says whether messages are on, what stops them now (neither a
channel nor mail, no connected peer with the repository, a policy that refused the last
[check of the channel](#checking-a-teams-channel), or the day's Work IQ budget used up), where each
value comes from, its last change, with **History…**, when a message was last sent, and its last 5
messages, each with its pull requests, how it ended and, once sent, **Open in Teams**.

- **Set up…** or **Edit…** opens a dialog where you choose the channel from your teams or type
  it, can have each message mention the whole channel, and can turn on **Mail the people who can
  approve** and a [reminder](pull-request-steps.md#the-reminder) with its working hours. It says how
  many of the repository's code owners you confirmed, and **Confirm people…** lets you
  [say who they are](#who-a-code-owner-is). A preview follows what you enter.
  **Send a test to me** mails that example to you only, and saves nothing. Nothing changes until
  you press **Save changes**.
- When messages would reach more than now (they turn on, go to another channel, start to mention
  the whole one or also go by mail), Save first checks the channel, then asks in the
  words of the command's question, with the warning when people outside your organization can read the channel, or may.
  Nothing is saved before you agree, and the row keeps the warning until the page is loaded
  again.
- **Turn off** and each value's own **Reset** apply at once. While messages are on,
  the channel and mail can't both go: messages need one of them.
- **History…** lists the repository's changes. **Restore previous value** asks as Save does when
  messages would reach more with it. Who a code owner is isn't restored: confirm them again.
- A change made in another page, by a restore or with the command shows in each open page within
  a few seconds.

The page uses these requests:

| Request | What it does |
| --- | --- |
| `GET /api/approval-messages` | Lists each repository with its values, where each comes from (`origins`), the `limits`, whether its messages could be sent now (`sends`) and that in words (`shown`), and its last `messages`. While those can't be read, `messages_unread` says why, else it is `null`. `can_change` and `why_not` say whether this page may change them. |
| `PUT /api/approval-messages` | Changes one repository's values, and answers it as the list does, with `warnings` and what stays `unknown`. A change with which messages reach more than now is answered 409, changing nothing, until it comes with exactly what you agreed to (below). |
| `POST /api/approval-messages/preview` | Shows a made-up message (`html` and `text`) with these values, and the `subject` it would have by mail while mail is on, without saving or sending anything. |
| `POST /api/approval-messages/test` | Mails the made-up message to you only, with these values, without saving them. |
| `GET /api/approval-messages/pull?repo=HOST/SLUG&number=N` | Says what became of the message for one pull request: its `state` (`none`, `waiting`, `sending`, `sent`, `cant-send`, `may-have-been-sent`, `left-out` or `unreported`, when its worker's release doesn't report it) and that in words (`text`), and what is known of `at_ms`, `to`, `people`, `link`, `why` and `fix`. Once sent, `reminder` has the same of its reminder, whose `state` can also be `off`, and which is `pending` when it can't be sent now but goes once it can. `mail` has all of this for the mail, with `left_out` (each `name` and `why`), where it says something else; without anything to say of the channel, the answer is the mail's. |
| `POST /api/approval-messages/leave-out` | Leaves the pull request `{"repo", "number"}` out of every later message, and answers its new state. Only the owner at this machine may. |
| `POST /api/approval-messages/dont-remind` | Stops the reminders of the pull request `{"repo", "number"}` only, in the channel and by mail, and answers its new state. Only the owner at this machine may. |
| `GET /api/approval-messages/people?repo=HOST/SLUG` | Lists the `people` you confirmed: `host`, `login`, `name`, `address`, and whether Teams mentions them (`mentioned`), else `why_not`. With `repo`, `owners` says how far those its `CODEOWNERS` names are confirmed. |
| `PUT /api/approval-messages/people` | Confirms one person, `{"host", "login", "name", "address"}`. It is answered 409 with whom the directory has, as `agree`, and saves once that comes back as `agreed`. An address outside your organization, or one that can't be checked, answers 400 and changes nothing. Only the owner at this machine may. |
| `DELETE /api/approval-messages/people?host=H&login=L` | Removes that person and deletes their address. Only the owner at this machine may. |
| `POST /api/approval-messages/ask` | Shows the message that would ask for the pull requests in `links` ([below](#ask-for-approval-of-any-open-pull-request)), without sending it. Only the owner at this machine may. |
| `POST /api/approval-messages/ask/confirm` | Sends exactly the message that the preview `{"id"}` showed, once. Only the owner at this machine may. |
| `GET /api/approval-messages/teams` | Lists the teams your account is a member of. |
| `GET /api/approval-messages/teams/{id}/channels` | Lists that team's channels. |
| `GET /api/approval-messages/connections` | Lists the repositories your folders, digital workers and connected peers have, for `proofkin repo notify`. |

The `PUT`, the preview and the test take the same body: `repo` (`HOST/SLUG`), and any of `on`,
`channel` (`team`, `team_id`, `channel` and `channel_id`), `mention_channel`, `mail`, `remind` (`off`, or
`1h` to `40h`) and `working_hours` (such as `mon-fri 09:00-17:00 Europe/Berlin`; without a zone,
the boss's own). The list also has the latter's `working_hours_parts` (`days`, `from`, `to` and
`zone`), for a form, and `working_hours_shown`. A value left
out stays as it is saved, and `null` resets it to its default. An invalid value answers 400
with the `error` and, when it is about one value, its `field`, and changes nothing. `on` needs a
channel or `mail`.

Turning messages on, turning mail on, or choosing another channel or mentioning the whole one
while they are on,
first checks through Work IQ that your account is signed in, is a member of the channel and may
post in it, as far as can be told without posting. If a check fails, nothing is saved. When
messages then reach more than
now, the 409's `agree` lists, in sentences, what you agree to: where and as whom they are posted,
who is mailed, what they say, and a warning when people outside your organization can read the
channel, or may.
The same request with that list as `agreed` saves the change; should what it does have changed
since, it is answered 409 again, with the new list. Your organization is the tenant of your Work
IQ sign-in. The Work IQ CLI doesn't say which that is, so after a sign-in through it Proofkin
takes the tenant that your own entry among the team's members gives; when it can't read that, the
warning says that people outside *may* read the channel. Whether the tenant's policy
and the channel's own settings let a message through is only known once one is posted or refused
there: [check the channel](#checking-a-teams-channel) to find out. After a refusal, the question
says why instead. Turning messages off, or no longer
mentioning the whole channel, needs no check.
These reads are audited with the purpose `command` and count toward the profile's budget.

The test goes by mail to your own Work IQ account, its only recipient, and nothing is posted in the channel or mailed to a code owner. With mail on, it shows you how the mail looks. Without a channel and without mail it is
refused, and nothing is sent. Its `result` is `sent`,
`refused`, `not-sent` (the budget is used up) or `no-answer` (Work IQ gave no answer, or one that
doesn't say it was sent, so it may have been: look in your inbox), with a `line` that says it in
words. It is never tried again by itself. It is audited
with the purpose `approval-message` and counts toward the profile's budget.

**What a `pr` step posts.** When a repository's messages are on, the boss posts the message that
[the pull request step](pull-request-steps.md#asking-code-owners-for-approval-4783) asks for, as
your account, in the channel you set: a `create_entity` on
`/teams/{team}/channels/{channel}/messages`, as an HTML body with headings, bold, lists and links.
It goes through the same audited client, with the purpose `approval-message`, and counts toward the
profile's budget and Work IQ's own limits, so a used-up budget stops it as it stops other calls.
It is posted at most once for each approval a pull request needs
([never twice](trust.md#asking-code-owners-in-a-teams-channel)), and the step's card says how it
went. With mail on, the same message also goes out [by mail](#by-mail-to-who-can-approve).

- **A refusal by the tenant's policy is a decision.** Work IQ's policy
  [allows no changes by default](https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/mcp/policy-governance-mcp),
  and only a real post shows whether a tenant lets this one through: run [the channel
  check](#checking-a-teams-channel) once. A refused message isn't tried again by itself, and none
  goes to that channel until a check posts there. Then, or once you choose another channel, the
  boss asks again for what still needs the approval, an hour after the refusal at the earliest.
  The step's card says *Can't send*, with the reason Work IQ gave and who can change that.
- **What passes is tried again.** When Work IQ can't be reached, doesn't start in 2 minutes, has
  too many requests, or needs a new sign-in, consent or billing, nothing was posted: the card
  says why and what to do, and the boss tries again an hour later.
- **Your settings hold until the post.** They are read again just before it: turning messages off,
  turning mail off, changing the channel or the reminder, or changing or removing a person it names
  stops a message or mail on its way, and the card says so.
- **No answer isn't a failure to send.** When Work IQ gives no answer, or one that doesn't say the
  message was posted or mailed, it may have been: the card says so, and to look in the channel or
  in your Sent Items before asking again, and the boss doesn't send it again by itself.

Only you can change these settings, confirm or remove a person, leave a pull request out, stop a
reminder, send a test or
[ask for an approval](#ask-for-approval-of-any-open-pull-request), with the command or in a page
open at this machine, where you can also list your teams: a page opened through another address
and a digital worker get 403. No peer request or MCP tool of Proofkin's leads to them, the only
plan option is `tell=off`, which can only stop a message, a file in a repository is never read for
them, and a model's step doesn't have the page's access token. Changes are kept in the
[settings history](web-ui.md#settings-history).

#### By mail to who can approve

Messages can also go by mail, from your account, or only by mail. Turn on **Mail the people who can
approve** in the dialog, or use `--mail on`. It is off until you do, also while the channel's
messages are on. Like the other values, it says where it comes from, has its own **Reset** and is in
the [settings history](web-ui.md#settings-history).

- **Who gets it.** The people who can approve the pull request and whom you
  [confirmed](#who-a-code-owner-is) with an address in your organization: at most 5 for a pull
  request. Never its author, whoever the step or the host says pushed to it last or someone who
  already approved this head, by any login you
  confirmed for them, nor a team's members; while who pushed last isn't known, no one. No address is
  guessed. Just before a mail goes, Proofkin looks each address up
  again and leaves out one that you removed or that the directory no longer has for that person.
  What the directory said counts for about an hour. While it can't be asked, as when your Work IQ
  sign-in ended, no mail goes, and Proofkin tries again an hour later.
  The step's card says who got no mail, and why. With no one left, no mail goes.
- **What it says.** The same as the channel's message, set for Outlook. The subject is plain text,
  such as *Approval needed: acme/shop PR 101 (+1)*: the first pull request and how many more, never a
  title. Work IQ's mail call takes one body, so the mail is sent as HTML and has no separate plain
  text part. Previews show its text.
- **When.** At the same times as [a message in the
  channel](pull-request-steps.md#when-a-message-is-sent), and by the same rules. A pull request
  whose author would get the mail for another one goes in a mail of its own, and so does one that
  someone who would get the mail pushed to last or already approved.
- **Each has its own outcome.** The channel's message and the mail are sent beside each other. When
  one fails, only that one is tried again, and the other isn't sent a second time. A mail that got no
  answer may have been sent: look in your Sent Items before you ask again. Each may go at most 20
  times a day for a repository.
- **Its calls** go through the same audited client as the channel's, with the purpose
  `approval-message`, and count toward the same budget. The look-ups of the addresses have the
  purpose `people-check` and a limit of their own, 500 a day, apart from your searches for people,
  and are audited without the address.

#### Who a code owner is

`CODEOWNERS` names logins, which Teams doesn't know. Say once for your profile who a login is, and
the messages of all its repositories show their name and mention them where they can approve. Where
[mail](#by-mail-to-who-can-approve) is on, it goes to the address you confirmed:

```powershell
proofkin repo notify people list --repo shop --profile me   # and how far its code owners are confirmed
proofkin repo notify people set ana-silva --name "Ana Silva" --mail ana@contoso.com --profile me
proofkin repo notify people remove ana-silva --profile me
```

The same is in **Settings › Merging › Ask code owners for approval**: **Confirm people…** in a
repository's dialog lists who its `CODEOWNERS` names that you haven't confirmed, and whom you
confirmed on its host, with **Edit…** and **Remove…**. **Save this person…** and **Remove…** ask
first, and apply at once, also when you then cancel the repository's dialog.

- **A person is a login on a host**, github.com unless you give `--host`: the same login on two
  hosts is two people. On Azure Repos, the login is their sign-in address. A team can't be
  confirmed: messages only name it.
- **The address must be in your organization.** `set` looks it up in the directory of your Work IQ
  account's organization, shows whom it found, and saves once you type `yes`. An address without a
  member there is refused, a guest's and another organization's account's too, and so is any address
  while the directory can't be read. Proofkin never guesses one from a login or takes one from a commit. The lookup is audited
  without the address, as a search for people, of which there are at most 100 a day.
- **Without `--mail`**, messages show their name but don't mention them, and they get no mail. The
  same goes for someone you confirmed with an account of another organization, until you set them
  again.
- **For a repository**, `list --repo` counts the people in the `CODEOWNERS` of its default branch:
  how many are confirmed, which of those have no address, and which aren't confirmed. The boss
  reads it with its own account for the host, and says why when it can't. Teams are listed apart,
  and entries that give an email address instead of a login aren't counted.
- **Removing a person deletes their address**, also from the change history. The history keeps
  that they were removed, and doesn't restore anyone. On Azure Repos, where the login is an address,
  it keeps nothing of them. A name can't have an address in it.
- **Only you** can set and remove people, at a terminal or in a page open at this machine: never a
  model's step, a peer, an MCP tool or a digital worker. `list` shows addresses, so it is refused to
  those too, as is the list in a page opened through another address, whose change history leaves
  these people out. `--json` prints what the API answers.

#### Ask for approval of any open pull request

You can also ask for the approval of up to 10 open pull requests of one repository that you name,
also ones that Proofkin didn't open, such as one from a fork, and also while the repository's own
messages are off. The repository needs a channel or mail turned on in its settings; it goes where
they say, and with mail on, the preview also lists the confirmed addresses it would be mailed to
and who is left out for want of one. **Ask for approval…** is in two
places:

- in **Settings › Merging › Ask code owners for approval**, where you type or paste the links, one
  on each line;
- in the **More…** menu of a pull request step's card, until the step is done. It fills in that
  pull request's link and looks it up at once.

**Show the message** looks the pull requests up and sends nothing. The dialog then shows where the
message goes and as whom, what to know of the channel, the pull requests that aren't ready and why,
earlier messages for the same ones, whom it asks, and the exact text. Where mail is on, it also shows
who gets the mail, who doesn't and why, its subject and its text. **Send the message** sends just
that, once. If anything in it changed by then, nothing is sent: the dialog shows the message
as it is now, and you press **Send the message** again. When it *may* have been sent, as no answer
came or how it ended couldn't be saved, look in the channel, or in your Sent Items for a mail,
first: the dialog doesn't offer to send it again. When only the message or only the mail failed,
asking again sends just that one, and nothing while that one can't be sent.

`proofkin repo notify ask` does the same on the command line:

```powershell
proofkin repo notify ask https://github.com/acme/shop/pull/7 --profile me         # only shows it
proofkin repo notify ask https://github.com/acme/shop/pull/7 --send --profile me  # asks, then sends
```

- **What it shows.** Which of the pull requests aren't ready and why, the channel, the people the
  message asks, its exact text, earlier messages for them, and any warnings. Without `--send`,
  that is all.
- **With `--send`** it shows the same, asks you to type `yes`, and posts exactly that. When
  something changed while you read it, it posts nothing and shows the message as it is now: run it
  again to send that one.
- **Through your running agent.** While the profile runs with `--ui`, that agent reads and posts,
  as it also knows your peers' repositories. Otherwise the command does it itself. When the agent
  was asked to send and its answer is lost, the command says that the message may have been sent:
  look in the channel before asking again.
- **JSON and exit code.** `--json` prints what the API answers below: the preview or, once you
  agreed, how it ended. The question goes to stderr. The exit code is 1 when none of the pull
  requests is ready, when the message wasn't sent or may not have been, and when the command is
  refused.
- **Who may.** `--send` needs a terminal and is refused in a model's step, its checks included,
  and for a digital worker. A model's step may only show the message, and sees whom a mail names
  but no address, in the text and in `--json`: the addresses are yours alone to see.

The dialog and the command use the API. `POST /api/approval-messages/ask` takes
`{"links": [...]}`, the addresses of the pull requests. The boss reads each one as it does before
a pull request step's message ([what must be missing
alone](pull-request-steps.md#when-a-message-is-sent)), and posts nothing. It answers:

- `html` and `text`, the exact message, and `to`, `posts_as` and `mentions_channel`: where and as
  whom it would be posted. The channel is the one in the repository's settings. Without one and
  without mail, the `error` says to choose one, and nothing is read. When mail is on and nothing
  can be posted in the channel, `no_post` says why.
- `mail`, where mail is on: `to` (each `name` and `address`), `left_out` (each `name` and `why`),
  `subject`, `html`, `text` and the numbers of its `pulls`, or `why_not` when none is sent.
- `pulls`, those it asks for, each with the `people` it names, and `not_ready`, those it leaves
  out, each with `why`: a required check that didn't pass, an open comment, a draft, one that isn't
  open, one the boss can't read, or one you left out with **Not this one**.
- `earlier`, the messages that asked for any of them before and were posted or may have been, and
  `warnings`, such as that people outside your organization can read the channel.
- `id`, which names this message for an hour, until it is sent or Proofkin restarts. It is `null`
  when none of the pull requests is ready, as there is no message then.

`POST /api/approval-messages/ask/confirm` takes `{"id"}`, looks again, and posts exactly what was
shown, in one call that is never made again. It answers how that ended: `state` (`sent`,
`cant-send` or `may-have-been-sent`) and `text`, with the mail's own in `mail`.
When the message would be another one by then (a pull request has a new commit, isn't ready any more or was asked for meanwhile, or the channel or
the account changed), it posts nothing and answers `"state": "changed"` with a new `preview`.

It is posted as a pull request step's message is, through the same audited client and with the
same purpose and budget, and a refusal by the tenant's policy is told in the same words. These
messages are in the same log as the others, count toward the same 20 a day for a repository, and
keep the boss from asking by itself for the same commit again. One that wasn't posted isn't tried
again by itself, also once what refused it is fixed or you choose another channel: ask again then.
The pull requests are only read: it doesn't follow, fix or merge them. A
[reminder](pull-request-steps.md#the-reminder) comes only while a step follows the pull request and
the repository's messages are on.

## Design notes

### Why

The decisions and requirements behind code live in Microsoft 365: specs in Word and
SharePoint, decisions in meetings, threads in Teams and mail. Work IQ lets an agent search and
ask about that data as the signed-in person, under the tenant's permissions, sensitivity
labels and policies. With it, a plan can start from what the team actually decided, and a task
can look things up while it works.

Two things make this more than another MCP server:

- **Proofkin is peer to peer.** Peers can belong to other people and other companies, so
  work data has to stay with the person it belongs to unless they decide otherwise.
- **Work IQ is per person and costs money.** It runs on the owner's delegated sign-in (there
  is no app-only access) and bills Copilot Credits per call.

### Principles

The sections of [How it works](#how-it-works) follow from these:

1. **Delegated, per person.** Work IQ runs as the profile's owner, signed in with their work
   account, and a digital worker uses that account only if the owner turns it on
   ([1. Account and sign-in](#1-account-and-sign-in)).
2. **Context, never proof.** Work IQ content is cited and unverified. It can shape a task; it
   can't prove a claim. Only checks do ([3. Content policy](#3-content-policy)).
3. **Work data stays with its owner.** Microsoft 365 content goes only to the owner's own
   agent and digital workers, unless the owner allows a peer to receive it, within the
   sensitivity labels they choose ([4. Data boundary](#4-data-boundary)).
4. **Fail closed.** Anything not known to be allowed is withheld, and denials are reported
   with who can fix them, never retried ([3. Content policy](#3-content-policy),
   [2. Client](#2-client)).
5. **Read by default.** Changes (send mail, post in Teams, edit a file) need the tenant's
   policy, the owner's opt-in and a sign-off on the exact operation, and run once
   ([7. Changes in Microsoft 365](#7-changes-in-microsoft-365)).
6. **Visible cost.** Every call is audited (without its text) and counted against daily and
   per-run budgets ([9. Audit, usage and budgets](#9-audit-usage-and-budgets)).
7. **Never in the way.** Without a Work IQ sign-in nothing changes. A Work IQ problem fails
   only the step that needs it, and says how to fix it
   ([10. Diagnostics and the web UI](#10-diagnostics-and-the-web-ui)).

### Work items

Each part is built by one or more Proofkin plans: the plan tracks the part (`track: #N`) and
each step works on one of its sub-issues (`issue=#N`). The whole is tracked in
[#36](https://github.com/mcbelton/proofkin/issues/36).

| Part | Item | Blocked by |
| --- | --- | --- |
| [#37](https://github.com/mcbelton/proofkin/issues/37) Connect an enterprise account | [#38](https://github.com/mcbelton/proofkin/issues/38) MCP client over streamable HTTP | |
| | [#39](https://github.com/mcbelton/proofkin/issues/39) Classified errors, safe retries | #38 |
| | [#40](https://github.com/mcbelton/proofkin/issues/40) Account and token store | |
| | [#41](https://github.com/mcbelton/proofkin/issues/41) Sign-in: PKCE or device code | #40 |
| | [#42](https://github.com/mcbelton/proofkin/issues/42) The Work IQ CLI connection | #38 |
| | [#43](https://github.com/mcbelton/proofkin/issues/43) `proofkin workiq doctor` | #39, #41 |
| [#44](https://github.com/mcbelton/proofkin/issues/44) Keep work data with its owner | [#45](https://github.com/mcbelton/proofkin/issues/45) Content policy | |
| | [#46](https://github.com/mcbelton/proofkin/issues/46) Grants per peer | |
| | [#47](https://github.com/mcbelton/proofkin/issues/47) Origin and plan checks | #45, #46 |
| | [#48](https://github.com/mcbelton/proofkin/issues/48) Audit and budgets | #38 |
| [#49](https://github.com/mcbelton/proofkin/issues/49) Work context in plans | [#50](https://github.com/mcbelton/proofkin/issues/50) `workiq=` step option | #39, #40, #45, #47, #48 |
| | [#51](https://github.com/mcbelton/proofkin/issues/51) `@workiq` steps | #50 |
| | [#52](https://github.com/mcbelton/proofkin/issues/52) Knowledge import | #40, #45, #47 |
| | [#53](https://github.com/mcbelton/proofkin/issues/53) Context in evidence | #50 |
| | [#54](https://github.com/mcbelton/proofkin/issues/54) Specs from SharePoint or OneDrive | #52 |
| [#55](https://github.com/mcbelton/proofkin/issues/55) A tool for tasks | [#56](https://github.com/mcbelton/proofkin/issues/56) The gateway | #39, #40, #45, #48 |
| | [#57](https://github.com/mcbelton/proofkin/issues/57) Peers' tasks with a grant | #56, #46 |
| | [#58](https://github.com/mcbelton/proofkin/issues/58) Changes with a sign-off | #56 |
| | [#271](https://github.com/mcbelton/proofkin/issues/271) Changes in plans: proposed, signed off, made once | #58 |
| | [#272](https://github.com/mcbelton/proofkin/issues/272) Changes in interactive tasks; `call_function` as a read tool | #271 |
| | [#59](https://github.com/mcbelton/proofkin/issues/59) Microsoft's Work IQ plugin | #56 |
| | [#60](https://github.com/mcbelton/proofkin/issues/60) Enterprise skills through `discover` | #59 |
| | [#61](https://github.com/mcbelton/proofkin/issues/61) Sign-off requests in Teams or mail (opt-in) | #58, #271, #272 |
| [#62](https://github.com/mcbelton/proofkin/issues/62) Web UI, docs and release | [#63](https://github.com/mcbelton/proofkin/issues/63) Work IQ account card | #41, #43, #48 |
| | [#64](https://github.com/mcbelton/proofkin/issues/64) Grants, plan editor, import, sources | #46, #50, #51, #52 |
| | [#65](https://github.com/mcbelton/proofkin/issues/65) Docs, admin guide, claims, live check | #50, #56, #63 |

Order: the client, account, content policy, grants and audit first (none needs a tenant),
then work context in plans and the doctor, then the gateway, the web UI and the docs, with
one release and one live check for the batch. The items marked later come after that.

### Open questions

- `contentProtection` may be missing on many results today, and failing closed can then
  withhold most of them. We start strict and show withheld counts, and revisit with
  Microsoft's guidance rather than add an override. In the
  [#94](https://github.com/mcbelton/proofkin/issues/94) sample only People results
  lacked it; the owner's own agent and digital workers get those, a peer never does
  ([3. Content policy](#3-content-policy)), until the Work IQ team says whether a missing value on People means `allowed`
  or "not evaluated" ([#241](https://github.com/mcbelton/proofkin/issues/241)).
- `@workiq` steps start with MCP `ask`. A2A (streaming, `contextId` conversations) may suit
  long answers better.
- Whether peers should share their Work IQ tenant id, so the web UI can say "same
  organization" next to a grant.
