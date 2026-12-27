#!/usr/bin/env python3
"""Runs a Cargo command of CI's `latency` job and writes how long it took, and whether it
passed, to the job's summary ($GITHUB_STEP_SUMMARY), also when it fails (#4185).

    python3 scripts/ci_timed.py "Release build" -- cargo test --release --no-run --test ui
    python3 scripts/ci_timed.py "Load budget" -- \
        cargo test --release --test ui -- --exact NAME... --nocapture

It exits as the command does. A command without --no-run is a gate: it names its tests in full
after --exact, and fails too when

- not every test it names ran and passed: Cargo passes a filter that matches no test;
- Cargo compiled something: the gates share the build step's build.
"""

import os
import re
import subprocess
import sys
import time

COLORS = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
COMPILED = re.compile(r"\s*Compiling (\S+) v")
RESULT = re.compile(r"test result: \w+\. (\d+) passed;")


def named_tests(command):
    """The tests a gate's command names, or None when it doesn't name them in full."""
    if "--" not in command:
        return None
    args = command[command.index("--") + 1 :]
    names = [arg for arg in args if not arg.startswith("-")]
    return names if "--exact" in args and names else None


def run(command):
    """Runs the command, passing its output on: its exit code, the tests that passed and the
    crates Cargo compiled."""
    passed, compiled = 0, []
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
    )
    for line in process.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        # rust-toolchain's action has Cargo color its output.
        plain = COLORS.sub("", line)
        if found := COMPILED.match(plain):
            compiled.append(found[1])
        if found := RESULT.match(plain):
            passed += int(found[1])
    return process.wait(), passed, compiled


def took(seconds):
    if seconds < 60:
        return f"{seconds:.1f} s"
    return f"{int(seconds) // 60} min {int(seconds) % 60:02d} s"


def main():
    args = sys.argv[1:]
    if len(args) < 3 or args[1] != "--":
        sys.exit("usage: ci_timed.py NAME -- COMMAND...")
    name, command = args[0], args[2:]
    gate = "--no-run" not in command
    tests = named_tests(command) if gate else []
    if tests is None:
        sys.exit(f"{name}: name the gate's tests in full, after `-- --exact`")
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    started = time.monotonic()
    try:
        code, passed, compiled = run(command)
    except OSError as error:
        print(error)
        code, passed, compiled = 1, 0, []
    seconds = time.monotonic() - started

    why = []
    if code != 0:
        why.append(f"exit code {code}")
    if gate and passed != len(tests):
        why.append(f"{passed} of the {len(tests)} tests it names passed")
    if gate and compiled:
        why.append(f"Cargo compiled {', '.join(compiled)} again")
    result = f"failed: {'; '.join(why)}" if why else "passed"
    line = f"- **{name}**: {took(seconds)}, {result}"
    print(line)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as file:
            file.write(line + "\n")
    if why:
        print(f"::error::{name} {result}")
        sys.exit(code if 0 < code < 256 else 1)


if __name__ == "__main__":
    main()
