"""A fake Work IQ CLI (`workiq mcp`: stdio, newline-delimited JSON-RPC) whose reads take time,
for tests/workiq_overlap.rs (#2757). Synthetic data only: it never reaches Microsoft 365.

Usage: workiq_slow_mcp.py <state dir> mcp [--account <email>]

Unlike tests/fixtures/workiq_cli_mcp.py, it reads every message as soon as it arrives and
answers each tools/call on a thread of its own once the call's delay has passed. Calls sent
together are answered in the order their delays end, not the order they came: out of order.

<state dir>/plan.json says how each call is answered, by its key (the call's `query`, else its
`entityUrls` joined with ","). It is read again for every call; a key it doesn't name is
answered at once. For example {"/me/messages": {"delay_ms": 800}}. Each field is optional:
  delay_ms     how long the call waits before it is answered (default 0)
  throttle     how many of the key's first calls are answered as Work IQ answers a throttled
               call: isError, with errorCode Throttled and retryAfterSeconds
  retry_after  the retryAfterSeconds of those answers (default 1)
  fail         answers every call of the key with isError and this text
  exit         the process exits, without answering anything, when the key's first call
               comes (once for the state dir: a process started again answers it)

Tools: `fetch` and `retrieve` (reads) and `send_mail` (a change). An answer that succeeds says
the key, the request id it answers and the process's --account (or null), as JSON text:
{"key": ..., "id": ..., "account": ...}.

Every event is appended to <state dir>/calls.jsonl as a JSON line with its `event`, `pid` and
`at_ms` (wall clock, in milliseconds):
  start     the process started, with its account (--account, or null)
  initialize  the client began its session (the MCP handshake)
  received  a tools/call came: its id, tool, key, and in_flight (the calls received and not
            yet answered, this one included)
  answered  a tools/call was answered: its id, key and outcome (ok, throttled or failed),
            written just before the answer is
  exit      the process exits, because of the key's call (see `exit` above)
"""

import hashlib
import json
import os
import sys
import threading
import time

STATE_DIR = sys.argv[1]
ARGV = sys.argv[2:]
ACCOUNT = ARGV[ARGV.index("--account") + 1] if "--account" in ARGV else None
TOOLS = [
    {"name": "fetch", "description": "Reads Microsoft Graph entities.", "inputSchema": {"type": "object"}},
    {"name": "retrieve", "description": "Searches Microsoft 365.", "inputSchema": {"type": "object"}},
    {"name": "send_mail", "description": "Sends a mail.", "inputSchema": {"type": "object"}},
]

# Guards stdout, the record and the counts below, so lines never interleave.
LOCK = threading.Lock()
IN_FLIGHT = [0]
CALLS = {}


def record(event, **fields):
    line = {"event": event, "pid": os.getpid(), "at_ms": int(time.time() * 1000)}
    line.update(fields)
    with open(os.path.join(STATE_DIR, "calls.jsonl"), "a", encoding="utf-8") as out:
        out.write(json.dumps(line) + "\n")


def send(message):
    sys.stdout.buffer.write(json.dumps(message).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()


def plan_for(key):
    try:
        with open(os.path.join(STATE_DIR, "plan.json"), encoding="utf-8") as plan:
            return json.load(plan).get(key) or {}
    except (OSError, ValueError):
        return {}


def key_of(arguments):
    if arguments.get("query"):
        return str(arguments["query"])
    return ",".join(str(url) for url in arguments.get("entityUrls") or [])


def answer(mid, key, how, nth):
    time.sleep(how.get("delay_ms", 0) / 1000.0)
    if how.get("fail"):
        outcome = "failed"
        result = {"content": [{"type": "text", "text": how["fail"]}], "isError": True}
    elif nth <= how.get("throttle", 0):
        outcome = "throttled"
        result = {
            "content": [{"type": "text", "text": "Too many requests. Try again later."}],
            "isError": True,
            "structuredContent": {
                "stoppedReason": "error",
                "errorCode": "Throttled",
                "retryAfterSeconds": how.get("retry_after", 1),
            },
        }
    else:
        outcome = "ok"
        text = json.dumps({"key": key, "id": mid, "account": ACCOUNT})
        result = {"content": [{"type": "text", "text": text}], "isError": False}
    with LOCK:
        IN_FLIGHT[0] -= 1
        record("answered", id=mid, key=key, outcome=outcome)
        send({"jsonrpc": "2.0", "id": mid, "result": result})


if ARGV[:1] != ["mcp"]:
    sys.stderr.write("Unrecognized command or argument '%s'.\n" % " ".join(ARGV))
    sys.exit(1)

def exits_now(key, how):
    """Whether the key's call makes the process exit: its first call for the state dir."""
    if not how.get("exit"):
        return False
    marker = os.path.join(STATE_DIR, "exited-" + hashlib.sha256(key.encode()).hexdigest()[:16])
    if os.path.exists(marker):
        return False
    open(marker, "w").close()
    return True


with LOCK:
    record("start", account=ACCOUNT)

while True:
    line = sys.stdin.buffer.readline()
    if not line:
        break
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    method, mid = msg.get("method"), msg.get("id")
    if mid is None:
        continue
    params = msg.get("params") or {}
    if method == "tools/call":
        arguments = params.get("arguments") or {}
        key = key_of(arguments)
        how = plan_for(key)
        with LOCK:
            IN_FLIGHT[0] += 1
            CALLS[key] = CALLS.get(key, 0) + 1
            nth = CALLS[key]
            record("received", id=mid, tool=params.get("name"), key=key, in_flight=IN_FLIGHT[0])
            if exits_now(key, how):
                record("exit", key=key)
                os._exit(3)
        worker = threading.Thread(target=answer, args=(mid, key, how, nth), daemon=True)
        worker.start()
        continue
    if method == "initialize":
        with LOCK:
            record("initialize")
        result = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "workiq", "version": "1.0.0"},
        }
        reply = {"jsonrpc": "2.0", "id": mid, "result": result}
    elif method == "tools/list":
        reply = {"jsonrpc": "2.0", "id": mid, "result": {"tools": TOOLS}}
    else:
        reply = {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "no method"}}
    with LOCK:
        send(reply)
