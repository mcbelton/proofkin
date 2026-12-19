# Connect other agents (MCP and A2A)

Other agents on your computer can hand work to your peers too: your editor's agent (VS
Code, Claude Code, any MCP client) or any A2A agent. They delegate tasks and run evidence
plans like you do in the web UI, and their work shows up under **Tasks** (marked *asked by
another agent*). They never run anything on your computer: work goes to connected peers,
whose results come back signed.

Turn it on in the web UI (**Connect other agents**, **Turn on**), or:

```powershell
proofkin connect --profile boss          # turns it on; prints the token and how to set up clients
proofkin connect --profile boss --new    # a new token (the old one stops working)
proofkin connect --profile boss --off
```

The running agent serves both with its web UI, so start it with `--ui` and a fixed
`--ui-port` to keep the address:

```powershell
proofkin --name boss --ui --ui-port 7420
```

| Client | Setup |
| --- | --- |
| VS Code | `.vscode/mcp.json`: `{"servers": {"proofkin": {"type": "http", "url": "http://127.0.0.1:7420/mcp", "headers": {"Authorization": "Bearer ${input:proofkin-token}"}}}, "inputs": [{"type": "promptString", "id": "proofkin-token", "password": true, "description": "Proofkin integration token"}]}` (VS Code asks for the token) |
| Claude Code | `claude mcp add --transport http proofkin http://127.0.0.1:7420/mcp --header "Authorization: Bearer <token>"` |
| Any MCP client | Streamable HTTP at `http://127.0.0.1:7420/mcp`, header `Authorization: Bearer <token>` |
| A2A agents | Agent card at `http://127.0.0.1:7420/.well-known/agent-card.json`; headers `Authorization: Bearer <token>` and `A2A-Version: 1.0` |

**MCP tools:** `list_peers` (who can take work: providers, shared folders and their
checks, squads with the built-in `#any`, and each peer's [capacity](accounts-and-profiles.md#capacity)), `capacity`
(one peer's or squad's load, machine, last hour, checks' typical costs and when it is
expected to have room), `delegate` (a task on a peer, in a folder it shares), `get_task` (waits for
the result, up to `wait_seconds`), `cancel_task`, `check_plan`, `draft_plan` (the
profile's model writes a plan from a goal, an issue or an Azure Boards work item, or a plan
and a note, and answers it with its problems and the questions it leaves open; it runs
nothing: see [Drafting a plan with a
model](plans.md#drafting-a-plan-with-a-model)), `run_plan` (an evidence
plan), `get_run` (its evidence report) and `import_spec` ([Spec Kit and
OpenSpec](specs-and-design.md#spec-kit-and-openspec)). For the [agent factory](lifecycle.md#the-agent-factory):
`factory_templates`, `factory_list`, `factory_draft`, `factory_check`, `factory_evaluate`
(the estimate, unless `confirm` is true; then it runs on your evaluation worker) and
`factory_status` (an evaluation's progress and report). Releasing, deploying, rolling back,
retiring, deprecating, approving, publishing and importing agents, drift watches and
improvements stay with you: those calls are refused with the command to run. `ask_standin`
asks your [stand-in](stand-in.md#stand-in) a `question` (see **Peers and agents ask the stand-in**
there). The server speaks the stateless 2026-07-28 revision (the
version in each request's `_meta`, which the `MCP-Protocol-Version`, `Mcp-Method` and
`Mcp-Name` headers must match; `server/discover`) and the `initialize`-based revisions
2025-03-26 to 2025-11-25. It keeps no sessions, so `GET /mcp` answers 405.

**MCP progress:** a `tools/call` of `delegate`, `run_plan` or `get_task` that waits
(`wait_seconds` above 0, 30 if left out) and has a progress token (`params._meta.progressToken`,
a string or a number) and `text/event-stream` in its `Accept` header is answered as a
Server-Sent Events stream, on both revisions. Each time the work's status changes (its state,
or what a step's peer says it is doing, e.g. `Running on worker: running check test`) the
server sends `notifications/progress` with your `progressToken`, an increasing `progress`
(1, 2, 3...) and the status as `message`. Last comes the tool call's response, the same
result as without streaming, and the stream closes; if `wait_seconds` runs out first, the
response says the work is still running (call `get_task`). A confirmed `factory_evaluate` and
`factory_status` stream the same way while an evaluation runs, with `3 of 8 runs done
(running)` as each `message`. Every other request gets one JSON
body, as before. Each stream, here and in A2A below, starts with an SSE comment (`: open`)
and `retry: 3000` before its first event, which SSE clients skip.

**A2A 1.0:** `SendMessage` with the work as text (a plan if it parses as one, else a task
for a peer; say where in the message's `metadata` or a data part: `peer`, `folder`,
`provider`, `mcp`, and `kind` to force `task` or `plan`). With `kind` `ask-standin`, the
agent card's skill of that name, the text is a question for your [stand-in](stand-in.md#stand-in)
instead (see **Peers and agents ask the stand-in** there). It waits for the result unless
`configuration.returnImmediately` is set; the task's artifacts are the peer's output, each
step's output and the evidence verdict. `GetTask`, `ListTasks` and `CancelTask` work on the
tasks other agents started. `SendStreamingMessage` takes the same params and starts the
work the same way, but answers as a Server-Sent Events stream (the agent card says
`capabilities.streaming: true`): each event's data is a JSON-RPC response whose result is
first `{"task"}`, then a `{"statusUpdate"}` each time the task's state or what its steps'
peers say they are doing changes (the message's text is the progress, e.g. `api on worker:
running check test (3 of 4)`), and last `{"task"}` again, finished and with its artifacts,
after which the stream closes. `SubscribeToTask` with an `id` follows a running task the
same way, starting with its current task; a finished task is refused
(`UnsupportedOperationError`), an unknown one is `TaskNotFoundError`. Problems found before
a stream starts (bad params, an unknown peer) are plain JSON-RPC errors. Push notifications
aren't offered (use `GetTask`); work that can't start with `SendMessage` (an unknown peer,
a plan with problems) comes back as a `TASK_STATE_REJECTED` task saying why.

**Security.** The token is per profile, kept in the profile's secret store, and works only
for `/mcp` and `/a2a`; the web UI's own token doesn't work there, and the integration token
doesn't work for the web UI's API. Requests from web pages of other sites (an `Origin`
header) are refused, as are other `Host`s (DNS rebinding). The server listens on
127.0.0.1 only. Turning it off, or a new token, takes effect within seconds, also when done
with `proofkin connect` while the agent runs. Agents with the token act with your peers'
trust in you: give it only to agents you would let delegate in your name. Digital workers
can't be connected to; they take work from their owner only.
