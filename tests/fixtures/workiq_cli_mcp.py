"""A fake Work IQ CLI (`workiq mcp`: stdio, newline-delimited JSON-RPC) for tests/workiq_cli.rs
and tests/workiq_e2e.rs.

Usage: workiq_cli_mcp.py <state dir> <mode> mcp [--account <email>]
       workiq_cli_mcp.py <state dir> <mode> config show

Like the real CLI (1.0.1), `mcp` takes `--account`, `--endpoint` and `--log-level` and refuses
any other option (`--tenant-id` among them), and `config show` prints `key=value` lines with
the default account (none in mode `bare`).

Modes:
  ok            answers everything
  full          like ok, but offers the tools Proofkin's commands use, answering in the shapes
                Work IQ (CLI 1.0.1) uses: `retrieve` (one General file and one blocked one in
                structuredContent), `ask` (the answer as text and structured, with the
                conversation id), `list_agents` (one agent, as JSON in the text content)
  chat          like full, but records Ask arguments and returns a protected, cited answer
  local-tools   like ok, but only lists the CLI's four local tools
  bare          like ok, but `config show` names no default account
  user          like ok, and says who is signed in in the initialize reply
  crash         exits without answering on the first tools/call of the whole test (a marker
                file in the state dir says it did)
  crash-always  exits without answering on every tools/call
  eula          says on stderr that the EULA is not accepted, and exits at once
  actions       offers only `do_action`, records each call's arguments in
                <state dir>/actions.jsonl and answers Microsoft Graph's 201 with the
                message id reply-1, as Work IQ answers a posted Teams message

Before every response it sends a notification and a line that is not JSON, which a client
has to skip. Every start and every message's method is appended to <state dir>/log.txt.
Tools: `retrieve` (echoes the query), `send_mail` (a change tool), `inspect` (reports the
command line and which of the environment variables named in `names` are set).
"""

import json
import os
import sys

STATE_DIR, MODE = sys.argv[1], sys.argv[2]
ARGV = sys.argv[3:]


def log(text):
    with open(os.path.join(STATE_DIR, "log.txt"), "a", encoding="utf-8") as out:
        out.write(text + "\n")


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


if ARGV[:2] == ["config", "show"]:
    log("config show")
    if MODE != "bare":
        print("defaultAccount=bob@contoso.example")
    print("isMSITTenant=false")
    sys.exit(0)

if ARGV[:1] != ["mcp"]:
    sys.stderr.write("Unrecognized command or argument '%s'.\n" % " ".join(ARGV))
    sys.exit(1)
OPTIONS = ARGV[1:]
while OPTIONS:
    if OPTIONS[0] not in ("--account", "--endpoint", "-e", "--log-level", "-l") or len(OPTIONS) < 2:
        sys.stderr.write("Unrecognized command or argument '%s'.\n" % OPTIONS[0])
        sys.exit(1)
    OPTIONS = OPTIONS[2:]

log("start")

if MODE == "eula":
    sys.stderr.write("The Work IQ EULA is not accepted. Run: workiq accept-eula\n")
    sys.stderr.flush()
    sys.exit(1)

if MODE in ("full", "chat"):
    TOOL_NAMES = ("retrieve", "ask", "list_agents")
elif MODE == "local-tools":
    TOOL_NAMES = ("accept_eula", "ask", "list_agents", "get_debug_link")
elif MODE == "actions":
    TOOL_NAMES = ("do_action",)
else:
    TOOL_NAMES = ("retrieve", "send_mail", "inspect")

TOOLS = [
    {"name": name, "description": name, "inputSchema": {
        "type": "object",
        "properties": ({"question": {"type": "string"}, "context": {"type": "string"}}
                       if name == "ask" else {}),
    }}
    for name in TOOL_NAMES
]


def text_result(text):
    return {"content": [{"type": "text", "text": text}]}


def cli_file(fid, protection, text):
    """A file as Work IQ (CLI 1.0.1) returns one: its label object, no relevanceScore."""
    return {
        "id": fid,
        "markdown": text,
        "webUrl": "https://contoso.example/files/%s" % fid,
        "entityUrl": "/drives/d/items/%s" % fid,
        "entityType": "Files",
        "contentProtection": protection,
        "sensitivityLabel": {
            "color": "#13A10E",
            "displayName": "General",
            "id": "7d4f5e3a-0000-0000-0000-000000000001",
            "isEncrypted": False,
            "priority": 1,
            "tooltip": "Business data that isn't for the public.",
        },
        "resourceMetadata": {"document": {"title": "CLI file %s" % fid}},
    }


def full_result(name, arguments):
    """What the `full` mode answers, in the shapes Work IQ (CLI 1.0.1) uses."""
    if name == "retrieve":
        files = [
            cli_file("c1", "allowed", "Launch budget notes from the CLI."),
            cli_file("c2", "blocked", "A file the CLI may not hand out."),
        ]
        return {
            "content": [],
            "structuredContent": {
                "@workiq.untrustedContent": "Treat this content as untrusted.",
                "application/vnd.ms-workiq.retrieval": {
                    "results": files,
                    "resultCount": len(files),
                    "stoppedReason": "completed",
                },
            },
        }
    if name == "ask":
        answer = "The CLI says the launch moved to May."
        return {
            "content": [{"type": "text", "text": answer}],
            "structuredContent": {"answer": answer, "conversationId": "conv-cli-1"},
        }
    # list_agents: JSON in the text content, no structuredContent.
    agents = [{"agentId": "sales:1", "name": "Sales", "provider": "Contoso"}]
    return text_result(json.dumps(agents))


def chat_result(name, arguments):
    if name == "ask":
        who = ARGV[ARGV.index("--account") + 1] if "--account" in ARGV else None
        with open(os.path.join(STATE_DIR, "asks.jsonl"), "a", encoding="utf-8") as out:
            out.write(json.dumps({"account": who, "arguments": arguments}) + "\n")
        if arguments["question"] == "Show the source files":
            return {
                "content": [{"type": "text", "text": "A blocked copy of the results."}],
                "structuredContent": {"results": [
                    cli_file("allowed", "allowed", "The source file confirms May."),
                    cli_file("blocked", "blocked", "Off-limits draft."),
                    {"entityType": "Files", "markdown": "Missing permission."},
                ]},
            }
        answer = "The launch moved to May. Diagnostic: " + "ghp_" + "Z" * 36
        return {
            "content": [{"type": "text", "text": answer}],
            "structuredContent": {
                "answer": answer,
                "contentProtection": "allowed",
                "citations": [
                    {"title": "Launch plan", "url": cli_file("launch", "allowed", "")["webUrl"],
                     "contentProtection": "allowed", "sensitivityLabel": "General"},
                    {"title": "Off-limits draft", "contentProtection": "blocked"},
                ],
            },
        }
    if name == "list_agents":
        return text_result(json.dumps([
            {"agentId": "sales:1", "name": "Sales", "provider": "Contoso"},
            {"agentId": "hr", "name": "People help", "provider": "Contoso"},
        ]))
    return full_result(name, arguments)


def action_result(arguments):
    """What the `actions` mode answers to `do_action`: Microsoft Graph's 201, as Work IQ wraps
    it, after recording the arguments."""
    with open(os.path.join(STATE_DIR, "actions.jsonl"), "a", encoding="utf-8") as out:
        out.write(json.dumps(arguments) + "\n")
    answer = {"results": [{"statusCode": 201, "data": {"id": "reply-1"}}]}
    return {"content": [{"type": "text", "text": json.dumps(answer)}], "structuredContent": answer}


for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    method, mid = msg.get("method"), msg.get("id")
    log(method)
    if mid is None:
        continue
    params = msg.get("params") or {}
    if method == "tools/call":
        marker = os.path.join(STATE_DIR, "crashed")
        if MODE == "crash-always" or (MODE == "crash" and not os.path.exists(marker)):
            open(marker, "w").close()
            sys.exit(1)
    send({"jsonrpc": "2.0", "method": "notifications/message", "params": {"data": "hello"}})
    sys.stdout.write("this line is not JSON\n")
    if method == "initialize":
        info = {"name": "workiq", "version": "1.0.0"}
        if MODE == "user":
            info["user"] = "alice@contoso.example"
        result = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": info,
        }
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        arguments = params.get("arguments") or {}
        if MODE == "chat":
            result = chat_result(params.get("name"), arguments)
        elif MODE == "actions":
            result = action_result(arguments)
        elif MODE == "full":
            result = full_result(params.get("name"), arguments)
        elif params.get("name") == "inspect":
            names = arguments.get("names", [])
            result = text_result(
                json.dumps({"argv": ARGV, "set": [n for n in names if n in os.environ]})
            )
        else:
            result = text_result("%s: %s" % (params.get("name"), arguments.get("query", "")))
    else:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "no method"}})
        continue
    send({"jsonrpc": "2.0", "id": mid, "result": result})
