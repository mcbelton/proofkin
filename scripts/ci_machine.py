#!/usr/bin/env python3
"""Watches the machine a CI job runs on, and reports what it saw (#3190).

The `test` job's runner froze or shut down in the evidence step about one run in ten from
12-17: with no log at all, or "The runner has received a shutdown signal" while the test
binaries built. A runner that runs out of disk or memory can't write its log, so this records
the machine as the job goes:

  watch --log FILE    appends a sample to FILE every 10 s, a JSON object a line: available
                      memory, swap used, free disk, processes and threads, load, memory and
                      I/O pressure (the share of time every task stalled on them, over 10 s),
                      the evidence step's cgroup (its memory, swap and processes it ended for
                      memory) and the biggest processes. It also posts the latest sample as
                      the commit status `ci / machine` (always success, so it holds nothing):
                      every minute, and every 15 s while the machine is short of memory or
                      stalls, so a run whose runner dies still leaves its last sample on the
                      commit: `gh api repos/OWNER/REPO/commits/SHA/statuses`.
  report --log FILE   prints the least memory and disk the job left, when, the biggest
                      processes then, the most pressure, what the cgroup used and ended, and
                      the last samples.
  sample --log FILE   appends one sample now: the report step's first, so the report and the
                      artifact hold the final counters.

The status needs GITHUB_TOKEN with `statuses: write`, GITHUB_REPOSITORY and
MACHINE_STATUS_SHA; without them it isn't posted. Linux only (/proc); the standard library only.
"""

import argparse
import json
import os
import signal
import time
import urllib.request

GIB = 1024**3
CONTEXT = "ci / machine"
# The cgroup ci.yml runs the evidence step in.
CGROUP = "/sys/fs/cgroup/proofkin-evidence"
# Short of memory or stalling: the status is posted every 15 s instead of every minute.
PRESSED_MEM = 3 * GIB
PRESSED_SWAP = 1 * GIB
PRESSED_PSI = 10.0


def meminfo():
    """/proc/meminfo's fields, in bytes."""
    values = {}
    with open("/proc/meminfo", encoding="ascii") as f:
        for line in f:
            key, _, rest = line.partition(":")
            fields = rest.split()
            if fields and fields[0].isdigit():
                values[key] = int(fields[0]) * 1024
    return values


def free_bytes(path):
    """Bytes free to an unprivileged user on `path`'s file system, or None."""
    try:
        st = os.statvfs(path)
    except OSError:
        return None
    return st.f_bavail * st.f_frsize


def processes(top=3):
    """(processes, threads, the `top` biggest as [name, rss bytes, pid])."""
    count = threads = 0
    sizes = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            with open(f"/proc/{entry}/status", encoding="utf-8", errors="replace") as f:
                status = f.read()
        except OSError:
            continue
        count += 1
        name, rss = "?", 0
        for line in status.splitlines():
            key, _, value = line.partition(":")
            value = value.strip()
            if key == "Name":
                name = value or "?"
            elif key == "VmRSS" and value:
                rss = int(value.split()[0]) * 1024
            elif key == "Threads" and value.isdigit():
                threads += int(value)
        sizes.append((rss, name, int(entry)))
    sizes.sort(reverse=True)
    return count, threads, [[name, rss, pid] for rss, name, pid in sizes[:top]]


def pressure(kind):
    """The share of the last 10 s in which every task stalled on `kind` (`memory`, `io`), in
    percent, from /proc/pressure; None where the kernel doesn't report it."""
    try:
        with open(f"/proc/pressure/{kind}", encoding="ascii") as f:
            for line in f:
                if line.startswith("full "):
                    for field in line.split()[1:]:
                        key, _, value = field.partition("=")
                        if key == "avg10":
                            return float(value)
    except (OSError, ValueError):
        pass
    return None


def cgroup(path=CGROUP):
    """The evidence step's cgroup, once ci.yml made it: its memory and swap now, its peak, and
    how many processes the kernel ended in it for memory. None before it exists."""
    def read(name):
        try:
            with open(os.path.join(path, name), encoding="ascii") as f:
                return f.read()
        except OSError:
            return None

    current = read("memory.current")
    if current is None:
        return None
    events = {}
    for row in (read("memory.events") or "").splitlines():
        key, _, value = row.partition(" ")
        if value.strip().isdigit():
            events[key] = int(value)
    def number(text):
        return int(text) if text and text.strip().isdigit() else None

    return {
        "mem": number(current),
        "swap": number(read("memory.swap.current")),
        "peak": number(read("memory.peak")),
        "oom_kills": events.get("oom_kill", 0),
    }


def sample(workspace):
    mem = meminfo()
    count, threads, top = processes()
    return {
        "t": time.strftime("%H:%M:%S", time.gmtime()),
        "mem_total": mem.get("MemTotal", 0),
        "mem_available": mem.get("MemAvailable", 0),
        "swap_total": mem.get("SwapTotal", 0),
        "swap_used": mem.get("SwapTotal", 0) - mem.get("SwapFree", 0),
        "disk_free": free_bytes("/"),
        "work_free": free_bytes(workspace),
        "procs": count,
        "threads": threads,
        "load": round(os.getloadavg()[0], 1),
        "psi_mem": pressure("memory"),
        "psi_io": pressure("io"),
        "cgroup": cgroup(),
        "top": top,
    }


def pressed(s):
    """Whether the machine is short of memory or stalls, in sample `s`."""
    stalls = [p for p in (s.get("psi_mem"), s.get("psi_io")) if p is not None]
    return (
        s["mem_available"] < PRESSED_MEM
        or s["swap_used"] > PRESSED_SWAP
        or any(p >= PRESSED_PSI for p in stalls)
    )


def gib(n):
    return "?" if n is None else f"{n / GIB:.1f}G"


def psi(value):
    return "?" if value is None else f"{value:.0f}%"


def line(s):
    """A sample in one line of at most 140 characters, a commit status's limit."""
    top = ", ".join(f"{name} {gib(rss)}" for name, rss, _ in s["top"][:2])
    cg = s.get("cgroup")
    held = f", cg {gib(cg['mem'])} oom {cg['oom_kills']}" if cg else ""
    text = (
        f"{s['t']} mem {gib(s['mem_available'])} free, swap {gib(s['swap_used'])}, "
        f"stall m{psi(s.get('psi_mem'))} io{psi(s.get('psi_io'))}{held}, "
        f"disk {gib(s['disk_free'])}; {top}"
    )
    return text[:140]


def post_status(description):
    """Posts `description` as the `ci / machine` status: None, or why it failed."""
    token = os.environ.get("GITHUB_TOKEN")
    repo = os.environ.get("GITHUB_REPOSITORY")
    sha = os.environ.get("MACHINE_STATUS_SHA")
    if not (token and repo and sha):
        return None
    api = os.environ.get("GITHUB_API_URL", "https://api.github.com")
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    run = os.environ.get("GITHUB_RUN_ID", "")
    attempt = os.environ.get("GITHUB_RUN_ATTEMPT", "1")
    body = {
        "state": "success",
        "context": CONTEXT,
        "description": description,
        "target_url": f"{server}/{repo}/actions/runs/{run}/attempts/{attempt}",
    }
    request = urllib.request.Request(
        f"{api}/repos/{repo}/statuses/{sha}",
        data=json.dumps(body).encode(),
        method="POST",
        headers={
            "Authorization": f"Bearer {token}",
            "Accept": "application/vnd.github+json",
            "User-Agent": "proofkin-ci-machine",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=10):
            return None
    except Exception as error:  # noqa: BLE001 - a status is only a breadcrumb
        return str(error)


def watch(args):
    stopping = []
    signal.signal(signal.SIGTERM, lambda *_: stopping.append(True))
    workspace = os.environ.get("GITHUB_WORKSPACE", os.getcwd())
    deadline = time.monotonic() + args.max_minutes * 60
    posted = None
    told = False
    while not stopping and time.monotonic() < deadline:
        s = sample(workspace)
        with open(args.log, "a", encoding="utf-8") as f:
            f.write(json.dumps(s) + "\n")
        every = args.pressed_every if pressed(s) else args.status_every
        if posted is None or time.monotonic() - posted >= every:
            posted = time.monotonic()
            error = post_status(line(s))
            if error and not told:
                told = True
                with open(args.log, "a", encoding="utf-8") as f:
                    f.write(json.dumps({"status_error": error[:300]}) + "\n")
        # Under pressure it samples often enough to post every `pressed_every` seconds.
        time.sleep(min(args.interval, args.pressed_every / 3) if pressed(s) else args.interval)


def append(args):
    """Appends one sample to the log: the last, as the report step starts, so the report and
    the artifact hold the final counters, an out-of-memory kill between samples included."""
    s = sample(os.environ.get("GITHUB_WORKSPACE", os.getcwd()))
    with open(args.log, "a", encoding="utf-8") as f:
        f.write(json.dumps(s) + "\n")


def report(args):
    samples = []
    try:
        with open(args.log, encoding="utf-8") as f:
            for raw in f:
                try:
                    item = json.loads(raw)
                except ValueError:
                    continue
                if "mem_available" in item:
                    samples.append(item)
                elif "status_error" in item:
                    print(f"Posting the `{CONTEXT}` status failed: {item['status_error']}")
    except OSError:
        print(f"No machine samples: {args.log} isn't there.")
        return
    if not samples:
        print("No machine samples.")
        return
    first, last = samples[0], samples[-1]
    memory = min(samples, key=lambda s: s["mem_available"])
    swap = max(samples, key=lambda s: s["swap_used"])
    known = [s for s in samples if s["disk_free"] is not None]
    busiest = max(samples, key=lambda s: s["procs"])
    biggest = ", ".join(f"{name} {gib(rss)}" for name, rss, _ in memory["top"])
    print(f"Machine, {len(samples)} samples from {first['t']} to {last['t']} UTC:")
    print(
        f"- memory: least available {gib(memory['mem_available'])} of "
        f"{gib(memory['mem_total'])} at {memory['t']}; biggest then: {biggest}"
    )
    print(f"- swap: most used {gib(swap['swap_used'])} of {gib(swap['swap_total'])} at {swap['t']}")
    if known:
        disk = min(known, key=lambda s: s["disk_free"])
        work = [s for s in known if s.get("work_free") is not None]
        least_work = min(work, key=lambda s: s["work_free"]) if work else None
        text = f"- disk: least free {gib(disk['disk_free'])} on / at {disk['t']}"
        text += f" (at the start {gib(first['disk_free'])})"
        if least_work and least_work["work_free"] != disk["disk_free"]:
            text += f"; on the workspace {gib(least_work['work_free'])} at {least_work['t']}"
        print(text)
    print(
        f"- processes: at most {busiest['procs']} with {busiest['threads']} threads at "
        f"{busiest['t']}; load at most {max(s['load'] for s in samples)}"
    )
    for kind, key in (("memory", "psi_mem"), ("I/O", "psi_io")):
        seen = [s for s in samples if s.get(key) is not None]
        if seen:
            worst = max(seen, key=lambda s: s[key])
            print(f"- {kind} stalls: at most {psi(worst[key])} of 10 s at {worst['t']}")
    held = [s for s in samples if s.get("cgroup")]
    if held:
        top = max(held, key=lambda s: s["cgroup"]["mem"] or 0)
        cg = held[-1]["cgroup"]
        peak = cg.get("peak") or top["cgroup"]["mem"]
        print(
            f"- the evidence step's cgroup: at most {gib(peak)} of memory, "
            f"{gib(max(s['cgroup']['swap'] or 0 for s in held))} of swap; "
            f"the kernel ended {cg['oom_kills']} of its processes for memory"
        )
    print("Last samples:")
    for s in samples[-6:]:
        print(f"  {line(s)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    watching = commands.add_parser("watch", help="sample the machine until stopped")
    watching.add_argument("--log", required=True)
    watching.add_argument("--interval", type=float, default=10)
    watching.add_argument("--status-every", type=float, default=60)
    watching.add_argument("--pressed-every", type=float, default=15)
    watching.add_argument("--max-minutes", type=float, default=90)
    reporting = commands.add_parser("report", help="print what a watch recorded")
    reporting.add_argument("--log", required=True)
    appending = commands.add_parser("sample", help="append one sample to the log now")
    appending.add_argument("--log", required=True)
    args = parser.parse_args()
    if args.command == "watch":
        watch(args)
    elif args.command == "sample":
        append(args)
    else:
        report(args)


if __name__ == "__main__":
    main()
