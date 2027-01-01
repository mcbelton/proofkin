#!/usr/bin/env python3
"""Evidence-driven development for proofkin.

Runs the quality gates and the test suite, matches every result against the claims in
evidence/claims.json and every .json file in evidence/claims/ (a claims file per change, so
parallel pull requests don't all add to the end of one file), and writes an evidence report
to target/evidence/:

  report.md    human-readable: gates, every claim with the evidence that proves it
  report.json  the same, machine-readable
  summary.md   short, for CI's run summary page (at most 1024 KB): the gates, the claims
               counted by status with only the unproven ones in full, the failed and slowest
               tests, and how much evidence isn't tied to a claim
  logs/*.log   raw output of each step

Fails (exit 1) when a gate fails, a claim has missing or failing evidence, or a test or
live check isn't tied to any claim. So every claim needs evidence, and every piece of
evidence has to prove a claim. Before anything runs, it fails when a claim has no id or
shares its id with another claim in any of the claims files, naming each such claim and its
file.

  python scripts/evidence.py           # fmt, clippy, tests (no credentials needed; used by CI)
  python scripts/evidence.py --live    # also the live internet test (real Copilot, gh sign-in)
  python scripts/evidence.py --no-gates  # skip fmt/clippy, e.g. while iterating
  python scripts/evidence.py --ids-only  # only check the claim ids (--claims FILE: another file)
  python scripts/evidence.py --no-gates --test-output FILE  # match saved test output
  python scripts/evidence.py --no-gates --test-output A --test-output B  # parts' results
  python scripts/evidence.py --no-gates --test-list LIST --test-output A --test-output B  # exact split
  python scripts/evidence.py --no-gates --partition count:1/2  # half the tests, no claims
  python scripts/evidence.py --no-gates --partition time:1/5 --times FILE  # a fifth, by time
  python scripts/evidence.py --split 5 --archive DIR --times FILE  # share a build's tests
  python scripts/evidence.py --no-gates --partition time:1/5 --archive DIR  # run a fifth of them
  python scripts/evidence.py --no-gates --test-output A --save-times FILE  # record test times
  python scripts/evidence.py --cargo-test  # run the tests with `cargo test` even with nextest
  python scripts/evidence.py --what-failed --report FILE --part-log A --part-log B  # for an issue

It runs the tests with cargo-nextest (`cargo nextest run --profile evidence`, each test in a
process of its own, in parallel) where it is installed, as on CI, and reads their results from
nextest's JUnit file (.config/nextest.toml), with the same test ids as `cargo test` gives.
Without nextest, as on workers, it runs `cargo test`. The report lists the slowest tests
(nextest times each test). --test-output reads a saved `cargo test` output or nextest JUnit
file; given more than once, it reads each as the results of a part of the tests and matches
the claims on all of them: a test that failed in any part failed, and a file it can't read
fails the tests. PROOFKIN_CARGO names another cargo program to run.

--partition SPEC runs only a part of the tests, with nextest's --partition (as count:1/2), and
matches no claims, as no part's results prove them all: CI's Windows tests run in parts that
way, and a last job matches the claims on every part's JUnit file (#2059). --partition
time:K/N --times FILE splits the tests by the per-test times in FILE instead (#2883): it lists
the tests (`cargo nextest list`), gives a test without a recorded time the median of the
recorded ones, assigns the longest first, each to the part with the least time so far, and
runs part K with a copy of .config/nextest.toml whose evidence profile's default-filter is
that part's tests. Without any recorded time for the tests, it splits them by name, as
count:K/N.

--archive DIR runs a part from tests built once, in another job, so that a part's time limit
covers only its tests (#4567). After `cargo nextest archive --archive-file DIR/tests.tar.zst`,
--split N --archive DIR --times FILE lists the tests once, splits them as time:K/N does and
writes each part's nextest config to DIR/part-K-of-N.toml (none without recorded times), with
debug information a test needs, which the archive leaves out, in DIR/symbols. --partition time:K/N
--archive DIR then unpacks both into the repository and runs part K, by its config or else as
count:K/N, without compiling or listing anything.

--save-times FILE, with --test-output, writes the per-test times of the nextest
JUnit files read to FILE, for --times; it writes nothing when one can't be read. --part-time
FILE, with --test-output, once for each part in order, reads how long that part's test step took
and its timeout ({"seconds": S, "timeout_minutes": M}, as CI's parts write it), and lists every
part's time in the report, the summary and --save-times's file (#4336). With --ref
refs/heads/main, a line says so when the slowest part took over 80% of its timeout. With the
variable PART_JOB, the name of the job that makes each part's results ("test (part {part})"), it
refuses a part's results unless the "attempt" in its --part-time file is the one that last ran that job in
this workflow run (#4950): a part that was re-run and failed before its upload leaves the results
of an earlier attempt. It asks GitHub as --what-failed does, and refuses what it can't verify.
--gate NAME=RESULT reports a gate that ran elsewhere, as fmt and clippy in a CI job of their own: it
passed only when RESULT is `success`.

--what-failed runs and matches nothing: it prints what the report-failure jobs of CI's workflows
put in their issue (#4336). First, a line for each step of the workflow run that GitHub stopped
at the step's time limit, which GitHub's annotation on the job tells:

    Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069

The count comes from the part's nextest output, --part-log, once for each part in order. When that
output shows that no test had started, the line ends with ", before any test started" instead;
without the output it ends after "minutes". Then the failing tests: --report's (report.json), and those a
timed-out part's output names, as such a part leaves no JUnit file. It prints nothing when it
knows of neither. It reads GitHub as scripts/ci_cancelled.py does, which must be beside it; when
it can't, it warns and still prints the failing tests.

With --live and PROOFKIN_LIVE_WORKIQ set (cli or hosted), it also runs the live Work IQ check
(scripts/live_workiq.py) against your tenant. A claim's live entry is a check name (a trailing
`*` matches its start), or {"check": ..., "needs": VAR} for a check that runs only when VAR
is set: without VAR it is "not run", like every live check without --live.
"""
import argparse
from collections import Counter
import datetime
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ElementTree

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLAIMS = os.path.join(REPO, "evidence", "claims.json")
CLAIMS_DIR = os.path.join(REPO, "evidence", "claims")
OUT = os.path.join(REPO, "target", "evidence")
LOGS = os.path.join(OUT, "logs")
# The nextest profile in .config/nextest.toml that writes the JUnit file.
NEXTEST_PROFILE = "evidence"
SLOWEST = 10
# The test binaries that need their debug information in a part of an --archive, as their tests
# read a backtrace's files and lines. Not every binary's: on Windows they take 10 GiB together.
NEED_SYMBOLS = {"proofkin::build_profiles"}
# The share of its step timeout a part of a run on main may take before the summary says so.
PART_MARGIN = 0.8
MAIN_REF = "refs/heads/main"
# GitHub's annotation on the job of a step it stopped at its timeout-minutes.
STEP_TIMEOUT = re.compile(r"The action '(.+)' has timed out after (\d+) minutes?\b")
# nextest's line for a test that finished: its result, how many finished (recent versions), its
# binary id and its name. A SLOW or TERMINATING test is still running.
FINISHED_TEST = re.compile(r"\s*(PASS|LEAK|LEAK-FAIL|FAIL|FAIL \+ LEAK|XFAIL|TIMEOUT|ABORT|SIG[A-Z]+)"
                           r" +\[[^\]]*\] +(?:\( *(\d+)/(\d+)\) +)?(\S+) +(\S+)")


def cargo():
    """The cargo program to run: PROOFKIN_CARGO when set (a test's stand-in), else cargo."""
    return os.environ.get("PROOFKIN_CARGO") or "cargo"


def nextest_version():
    """cargo-nextest's version line when it is installed, else None."""
    try:
        out = subprocess.run([cargo(), "nextest", "--version"], cwd=REPO, capture_output=True, text=True)
    except OSError:
        return None
    lines = (out.stdout or "").strip().splitlines()
    return lines[0] if out.returncode == 0 and lines else None


def junit_files(target_dir):
    """Where nextest may write the evidence profile's JUnit file: under the target directory
    (recent versions) or the repository's target/ (older ones), first found first."""
    target_dir = target_dir if os.path.isabs(target_dir) else os.path.join(REPO, target_dir)
    candidates = [os.path.join(target_dir, "nextest", NEXTEST_PROFILE, "junit.xml"),
                  os.path.join(REPO, "target", "nextest", NEXTEST_PROFILE, "junit.xml")]
    return list(dict.fromkeys(candidates))


def run(name, cmd, env=None):
    """Runs `cmd`, saving combined output to logs/<name>.log. Returns (ok, output)."""
    print(f"== {name}: {' '.join(cmd)}", flush=True)
    log = os.path.join(LOGS, f"{name}.log")
    # Keep partial output on timeout, and do not wait for EOF on inherited pipes.
    with open(log, "wb") as log_file:
        proc = subprocess.run(cmd, cwd=REPO, env={**os.environ, **(env or {})},
                              stdout=log_file, stderr=subprocess.STDOUT)
    with open(log, "r", encoding="utf-8", errors="replace") as log_file:
        out = log_file.read()
    print(f"   {'ok' if proc.returncode == 0 else 'FAILED'} (log: target/evidence/logs/{name}.log)", flush=True)
    return proc.returncode == 0, out


def target_of(path):
    """Cargo test target name from a 'Running' path: lib, bin, or the test file stem."""
    stem = os.path.splitext(os.path.basename(path.replace("\\", "/")))[0]
    if stem == "lib":
        return "lib"
    if stem == "main":
        return "bin"
    return stem


def parse_tests(output):
    """{test id: 'ok' | 'FAILED' | 'ignored'} from `cargo test` output."""
    results, target = {}, "?"
    for line in output.splitlines():
        running = re.match(r"^\s*Running (?:unittests )?(\S+)", line)
        if running:
            target = target_of(running.group(1))
            continue
        if re.match(r"^\s*Doc-tests ", line):
            target = "doc"
            continue
        test = re.match(r"^test (\S+) \.\.\. (ok|FAILED|ignored)\b", line)
        if test:
            results[f"{target}::{short_name(test.group(1))}"] = test.group(2)
    return results


def short_name(name):
    """A test name as cargo prints it, without the `tests` module."""
    name = name.replace("::tests::", "::")
    return name[len("tests::"):] if name.startswith("tests::") else name


def failed_output(output):
    """{test id: its lines of `cargo test` output} for each failed test.

    A section runs from the `---- name stdout ----` line to the next such line, the
    target's `failures:` list of names or the next test target. A test that runs itself as
    a child process prints the child's whole report inside its panic message: its sections,
    its own `failures:` lists and, if the child doesn't capture output, the child's panic
    after them. So only the last list of names before the next target ends a section.
    """
    lines = output.splitlines()
    ends, last = set(), None
    for i, line in enumerate(lines):
        if re.match(r"^\s*(?:Running |Doc-tests )", line):
            ends.add(last)
            last = None
        elif re.match(r"^failures:\s*$", line):
            following = next((rest for rest in lines[i + 1:] if rest.strip()), "")
            if not re.match(r"^---- \S+ stdout ----$", following):
                last = i
    ends.add(last)
    sections, target, current = {}, "?", None
    for i, line in enumerate(lines):
        running = re.match(r"^\s*Running (?:unittests )?(\S+)", line)
        if running:
            target, current = target_of(running.group(1)), None
            continue
        if re.match(r"^\s*Doc-tests ", line):
            target, current = "doc", None
            continue
        header = re.match(r"^---- (\S+) stdout ----$", line)
        if header:
            current = sections.setdefault(f"{target}::{short_name(header.group(1))}", [])
            current.append(line)
            continue
        if i in ends:
            current = None
        if current is not None:
            current.append(line)
    return sections


def binary_target(binary_id):
    """A test id's target from a nextest binary id, as `cargo test` names it: the library
    (`proofkin`) is lib, a binary (`proofkin::bin/proofkin`) bin, a test file
    (`proofkin::agents`) its stem."""
    _, has_target, rest = binary_id.partition("::")
    if not has_target:
        return "lib"
    kind, _, name = rest.partition("/")
    if kind == "bin" and name:
        return "bin"
    return name or kind


def parse_junit(text, runs=None):
    """({test id: 'ok' | 'FAILED' | 'ignored'}, {test id: its output lines} for each failed
    test, {test id: seconds}) from nextest's JUnit file, with the ids of `parse_tests`."""
    root = ElementTree.fromstring(text)
    results, sections, seconds = {}, {}, {}
    suites = [root] if root.tag == "testsuite" else root.iter("testsuite")
    for suite in suites:
        for case in suite.findall("testcase"):
            name = case.get("name", "")
            binary = case.get("classname") or suite.get("name", "")
            if runs is not None and case.find("skipped") is None:
                runs[binary, name] += 1
            test_id = f"{binary_target(binary)}::{short_name(name)}"
            failure = case.find("failure")
            if failure is None:
                failure = case.find("error")
            if failure is not None:
                results[test_id] = "FAILED"
                lines = [f"---- {name} stdout ----"]
                lines += (failure.text or failure.get("message") or "").splitlines()
                for stream in ("system-out", "system-err"):
                    out = case.find(stream)
                    if out is not None and out.text:
                        lines += out.text.splitlines()
                sections[test_id] = lines
            else:
                results[test_id] = "ignored" if case.find("skipped") is not None else "ok"
            try:
                seconds[test_id] = float(case.get("time", ""))
            except ValueError:
                pass
    return results, sections, seconds


def is_junit(text):
    start = text.lstrip()[:200]
    return start.startswith("<?xml") or start.startswith("<testsuites") or start.startswith("<testsuite")


def slowest(seconds):
    """The SLOWEST slowest tests, [{id, seconds}], slowest first."""
    ranked = sorted(seconds.items(), key=lambda item: (-item[1], item[0]))[:SLOWEST]
    return [{"id": test_id, "seconds": round(secs, 3)} for test_id, secs in ranked]


# Which result of a test that more than one part's results have counts: a failure, then a pass.
RESULT_RANK = {"FAILED": 2, "ok": 1, "ignored": 0}


def merge_results(into, part):
    """Adds a part's results ({test id: result}, {test id: output lines}, {test id: seconds}) to
    `into`'s: a test in more than one part failed if it failed in any, else passed if it passed
    in any, and took its longest time."""
    tests, sections, seconds = into
    part_tests, part_sections, part_seconds = part
    for test_id, status in part_tests.items():
        if RESULT_RANK.get(status, 0) >= RESULT_RANK.get(tests.get(test_id), -1):
            tests[test_id] = status
    for test_id, lines in part_sections.items():
        sections.setdefault(test_id, lines)
    for test_id, secs in part_seconds.items():
        seconds[test_id] = max(secs, seconds.get(test_id, secs))


def read_saved_results(paths, test_list=None):
    """The results in saved `cargo test` outputs or nextest JUnit files `paths`, as parts of the
    tests: ({test id: result}, {test id: output lines}, {test id: seconds}), the runner the
    report names, and [{file, why}] for unreadable files or a split that doesn't match
    nextest's listing. Check raw binary and test names before shortening them for claims."""
    tests, sections, seconds, unread = {}, {}, {}, []
    runs = Counter() if test_list else None
    junits = outputs = 0
    for path in paths:
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                saved = f.read()
            if is_junit(saved):
                part = parse_junit(saved, runs)
                junits += 1
            else:
                part = (parse_tests(saved), failed_output(saved), {})
                outputs += 1
        except (OSError, ElementTree.ParseError) as e:
            why = e.strerror if isinstance(e, OSError) and e.strerror else str(e)
            unread.append({"file": path, "why": why})
            continue
        merge_results((tests, sections, seconds), part)
    if test_list:
        try:
            with open(test_list, encoding="utf-8") as f:
                expected = Counter(listed_tests(f.read()))
        except (OSError, ValueError, AttributeError) as e:
            unread.append({"file": test_list, "why": str(e)})
        else:
            if not expected or outputs:
                unread.append({"file": test_list, "why": "expected a nonempty nextest list and JUnit results"})
            for reason, difference in [("missing", expected - runs), ("extra or repeated", runs - expected)]:
                if difference:
                    binary, name = next(iter(difference))
                    unread.append({"file": test_list,
                                   "why": f"{sum(difference.values())} {reason} test(s), first: {binary}::{name}"})
    runners = []
    if junits:
        runners.append("cargo-nextest (saved JUnit file)" if junits == 1
                       else f"cargo-nextest ({junits} saved JUnit files)")
    if outputs:
        runners.append("cargo test (saved output)" if outputs == 1 else f"cargo test ({outputs} saved outputs)")
    return (tests, sections, seconds), ", ".join(runners) or "none (no saved results read)", unread


def junit_times(text):
    """{binary id: {test name: seconds}} from nextest's JUnit file, by nextest's own names, as
    `cargo nextest list` gives them."""
    root = ElementTree.fromstring(text)
    times = {}
    suites = [root] if root.tag == "testsuite" else root.iter("testsuite")
    for suite in suites:
        for case in suite.findall("testcase"):
            binary = case.get("classname") or suite.get("name", "")
            name = case.get("name", "")
            try:
                secs = float(case.get("time", ""))
            except ValueError:
                continue
            cases = times.setdefault(binary, {})
            cases[name] = max(secs, cases.get(name, secs))
    return times


def read_part_times(paths):
    """[{part, of, seconds, timeout_minutes}] from --part-time's files, one for each part in
    order, with the attempt of the run that wrote it where the file has one. Both times are None
    for a file that is missing or can't be read, as when the part's tests never started."""
    parts = []
    for number, path in enumerate(paths, 1):
        saved = None
        try:
            with open(path, encoding="utf-8") as f:
                saved = json.load(f)
            seconds, timeout = float(saved["seconds"]), float(saved["timeout_minutes"])
            if not (0 <= seconds < float("inf") and 0 < timeout < float("inf")):
                raise ValueError("not a time and a timeout")
        except (OSError, ValueError, KeyError, TypeError):
            seconds = timeout = None
        part = {"part": number, "of": len(paths), "seconds": seconds, "timeout_minutes": timeout}
        attempt = saved.get("attempt") if isinstance(saved, dict) else None
        if type(attempt) is int and attempt > 0:
            part["attempt"] = attempt
        parts.append(part)
    return parts


def latest_attempts(names):
    """{name: attempt} for each of this workflow run's jobs `names`: the attempt that last ran
    it. In a called workflow GitHub names a job `<calling job> / <name>`. A job that a partial
    re-run didn't run again keeps its start time, so when it is listed for later attempts too,
    the first attempt with its latest start is the one that ran it."""
    # Only here, as in timed_out_steps.
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import ci_cancelled

    path = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['GITHUB_RUN_ID']}/jobs"
    jobs, page = [], 1
    while True:
        answer = ci_cancelled.read(path, "filter=all", "per_page=100", f"page={page}")
        jobs += answer["jobs"]
        if len(jobs) >= answer["total_count"]:
            break
        if not answer["jobs"]:
            raise ValueError(f"GitHub listed {len(jobs)} of this run's {answer['total_count']} jobs")
        page += 1
    latest = {}
    for name in names:
        runs = [(job["started_at"], job["run_attempt"]) for job in jobs
                if job["name"] == name or job["name"].endswith(f" / {name}")]
        if runs:
            started = max(start for start, _ in runs)
            latest[name] = min(attempt for start, attempt in runs if start == started)
    return latest


def stale_parts(parts, outputs, part_job):
    """[{file, why}] for each part's results in `outputs` that don't come from the latest
    attempt of the job that makes them (`part_job`, with the part's number for {part}), or can't
    be shown to: a part that failed before its upload leaves an earlier attempt's (#4950). Takes
    their times out of `parts` (read_part_times), and their logs out of the report's, in which
    --what-failed would find that attempt's failures. Results that are only missing are left to
    read_saved_results."""
    names = [part_job.replace("{part}", str(part["part"])) for part in parts]
    latest, error = {}, None
    for tried in range(1, 4):
        try:
            latest, error = latest_attempts(names), None
            break
        except (OSError, RuntimeError, ValueError, KeyError, TypeError, AttributeError) as e:
            error = f"can't read this run's jobs: {type(e).__name__}: {' '.join(str(e).split())}"
            if tried < 3:
                time.sleep(tried)
    problems = []
    for part, output, name in zip(parts, outputs, names):
        recorded, expected = part.get("attempt"), latest.get(name)
        if recorded is None and not os.path.exists(output):
            continue
        if expected is None:
            why = (f"can't verify the results of part {part['part']}, recorded attempt "
                   f"{recorded or 'none'}: {error or f'this run has no job {name}'}")
        elif recorded is None:
            why = (f"can't verify the results of part {part['part']}: recorded attempt none, "
                   f"expected attempt {expected}, the latest of {name}")
        elif recorded != expected:
            why = (f"stale results of part {part['part']}: recorded attempt {recorded}, "
                   f"expected attempt {expected}, the latest of {name}")
        else:
            continue
        part["seconds"] = part["timeout_minutes"] = None
        log = os.path.join(LOGS, f"test-{part['part']}.log")
        if os.path.exists(log):
            os.remove(log)
        problems.append({"file": output, "why": why})
    return problems


def margin_line(parts, ref):
    """For a run on main, the line that names the slowest of `parts` (read_part_times) when it
    took over PART_MARGIN of its step timeout, else None."""
    timed = [part for part in parts if part["seconds"] is not None]
    if ref != MAIN_REF or not timed:
        return None
    slow = max(timed, key=lambda part: part["seconds"] / part["timeout_minutes"])
    if slow["seconds"] <= PART_MARGIN * slow["timeout_minutes"] * 60:
        return None
    return (f"**Close to the timeout:** Tests (part {slow['part']} of {slow['of']}) took "
            f"{duration(slow['seconds'])}, over {PART_MARGIN:.0%} of its "
            f"{slow['timeout_minutes']:g}-minute step timeout.")


def duration(seconds):
    minutes, rest = divmod(round(seconds), 60)
    return f"{minutes} min {rest} s"


def save_times(paths, out, parts=()):
    """Writes the per-test times in the nextest JUnit files `paths` to `out`, as
    {"tests": {binary id: {test name: seconds}}}, for --times, with `parts` (read_part_times)
    as "parts" when there are any. Writes nothing when a file can't be read or has no times, so
    a part's missing results never become the latest times."""
    times = {}
    for path in paths:
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                text = f.read()
            part = junit_times(text) if is_junit(text) else {}
        except (OSError, ElementTree.ParseError):
            part = {}
        if not part:
            print(f"   not saving the test times: {path} has none", flush=True)
            return False
        for binary, cases in part.items():
            into = times.setdefault(binary, {})
            for name, secs in cases.items():
                into[name] = max(secs, into.get(name, secs))
    folder = os.path.dirname(out)
    if folder:
        os.makedirs(folder, exist_ok=True)
    saved = {"tests": times, **({"parts": parts} if parts else {})}
    with open(out, "w", encoding="utf-8") as f:
        json.dump(saved, f, indent=1, sort_keys=True)
    count = sum(len(cases) for cases in times.values())
    print(f"   saved the times of {count} tests to {out}", flush=True)
    return True


def read_times(path):
    """{(binary id, test name): seconds} that --save-times wrote to `path`; {} when there is no
    such file or it can't be read."""
    try:
        with open(path, encoding="utf-8") as f:
            saved = json.load(f)
    except (OSError, ValueError):
        return {}
    tests = saved.get("tests") if isinstance(saved, dict) else None
    times = {}
    for binary, cases in (tests if isinstance(tests, dict) else {}).items():
        for name, secs in (cases if isinstance(cases, dict) else {}).items():
            if isinstance(secs, (int, float)) and not isinstance(secs, bool) and secs >= 0:
                times[(binary, name)] = float(secs)
    return times


def split_by_time(tests, times, parts):
    """`tests` [(binary id, test name)] in `parts` parts of about the same time by their recorded
    `times` {test: seconds}: the longest first, each to the part with the least time so far
    (the first of them on a tie). A test without a time counts the median of the recorded times
    of `tests`. ([[test] for each part], [seconds of each part]), or None when none of `tests`
    has a time: then they split by name, with nextest's count partition."""
    tests = sorted(set(tests))
    known = [times[test] for test in tests if test in times]
    if not known:
        return None
    median = statistics.median(known)
    weight = {test: times.get(test, median) for test in tests}
    split, loads = [[] for _ in range(parts)], [0.0] * parts
    for test in sorted(tests, key=lambda test: (-weight[test], test)):
        part = min(range(parts), key=lambda i: (loads[i], i))
        split[part].append(test)
        loads[part] += weight[test]
    return split, loads


def listed_tests(listing):
    """[(binary id, test name)] in `cargo nextest list --message-format json`'s output: the tests
    a run would run, not the ignored ones."""
    suites = json.loads(listing).get("rust-suites") or {}
    return sorted((suite.get("binary-id") or binary, name)
                  for binary, suite in suites.items()
                  for name, case in (suite.get("testcases") or {}).items()
                  if ((case or {}).get("filter-match") or {}).get("status", "matches") == "matches")


def listed_binaries(listing):
    """{binary id: path} of the test binaries in `cargo nextest list --message-format json`'s output."""
    suites = (json.loads(listing).get("rust-suites") or {}).values()
    return {suite.get("binary-id", ""): suite["binary-path"] for suite in suites if suite.get("binary-path")}


def filterset(tests):
    """A nextest filterset that matches exactly `tests` [(binary id, test name)]."""
    def text(value):
        return re.sub(r"([\\),])", r"\\\1", value)
    by_binary = {}
    for binary, name in sorted(tests):
        by_binary.setdefault(binary, []).append(name)
    if not by_binary:
        return "none()"
    return " | ".join(
        f"(binary_id(={text(binary)}) & ({' | '.join(f'test(={text(name)})' for name in names)}))"
        for binary, names in by_binary.items())


def part_config(config, tests):
    """The nextest config text `config` with the evidence profile's default-filter set to match
    exactly `tests`, so `cargo nextest run` with it runs only them."""
    header = f"[profile.{NEXTEST_PROFILE}]"
    line = f"default-filter = {json.dumps(filterset(tests))}"
    lines = config.splitlines()
    at = next((i for i, text in enumerate(lines) if text.strip() == header), None)
    if at is None:
        lines += ["", header, line]
    else:
        lines.insert(at + 1, line)
    return "\n".join(lines) + "\n"


def list_tests(env):
    """([(binary id, test name)] of every test nextest runs, {binary id: path} of their binaries), built as
    `cargo nextest run` builds them, or None when they couldn't be listed (as when they don't
    build): its log is logs/list.log."""
    cmd = [cargo(), "nextest", "list", "--locked", "--profile", NEXTEST_PROFILE, "--color", "never",
           "--message-format", "json"]
    print(f"== list: {' '.join(cmd)}", flush=True)
    log = os.path.join(LOGS, "list.log")
    with open(log, "wb") as log_file:
        proc = subprocess.run(cmd, cwd=REPO, env={**os.environ, **env}, stdout=subprocess.PIPE,
                              stderr=log_file)
    listing = proc.stdout.decode("utf-8", errors="replace")
    try:
        listed = (listed_tests(listing), listed_binaries(listing)) if proc.returncode == 0 else None
    except (ValueError, AttributeError):
        listed = None
    print(f"   {'ok' if listed is not None else 'FAILED'} (log: target/evidence/logs/list.log)", flush=True)
    return listed


def time_partition(part, parts, times_file, env):
    """The arguments that make `cargo nextest run` run part `part` of `parts` of the tests, split
    by the recorded times in `times_file` (split_by_time): a config whose evidence profile runs
    only that part's tests. Without a recorded time for any of them, nextest's
    count:part/parts, the split by name. None when the tests couldn't be listed."""
    by_name = ["--partition", f"count:{part}/{parts}"]
    times = read_times(times_file) if times_file else {}
    if not times:
        print(f"   no recorded test times in {times_file or '(no --times)'}: splitting the tests by name "
              f"(count:{part}/{parts})", flush=True)
        return by_name
    # Listing builds the tests: a part stopped meanwhile leaves this log, not none, for --what-failed.
    with open(os.path.join(LOGS, "test.log"), "w", encoding="utf-8") as log:
        log.write("Listing the tests to split them by time: none has started.\n")
    listed = list_tests(env)
    if listed is None:
        return None
    configs = part_configs(listed[0], times, parts, f"count:{part}/{parts}")
    if configs is None:
        return by_name
    path = os.path.join(OUT, f"nextest-{part_file(part, parts)}")
    with open(path, "w", encoding="utf-8") as f:
        f.write(configs[part - 1])
    return ["--config-file", path]


def part_file(part, parts):
    """The name of the nextest config that runs part `part` of `parts`."""
    return f"part-{part}-of-{parts}.toml"


def part_configs(tests, times, parts, by_name):
    """The nextest config of each of `parts` parts of `tests`, split by their recorded `times`
    (split_by_time), or None when none of them has one: they split `by_name`."""
    split = split_by_time(tests, times, parts)
    if split is None:
        print(f"   none of the {len(tests)} tests has a recorded time: splitting them by name "
              f"({by_name})", flush=True)
        return None
    groups, loads = split
    timed = sum(test in times for test in tests)
    print(f"   {len(tests)} tests split by time ({timed} with a recorded time, the others count the median): "
          + ", ".join(f"part {i + 1} {len(group)} tests, {loads[i]:.0f} s" for i, group in enumerate(groups)),
          flush=True)
    try:
        with open(os.path.join(REPO, ".config", "nextest.toml"), encoding="utf-8") as f:
            config = f.read()
    except OSError:
        config = ""
    return [part_config(config, group) for group in groups]


def split_archive(parts, times_file, archive, env):
    """Writes what the parts need besides the test archive in folder `archive` (--split): each
    part's nextest config, unless the tests split by name, and the debug information (Windows'
    .pdb file) of the binaries in NEED_SYMBOLS, by its path in the repository. False when the
    tests couldn't be listed."""
    listed = list_tests(env)
    if listed is None:
        print("  The tests couldn't be listed; end of the log:")
        with open(os.path.join(LOGS, "list.log"), encoding="utf-8", errors="replace") as f:
            for line in f.read().splitlines()[-40:]:
                print(f"    {line}")
        return False
    tests, binaries = listed
    os.makedirs(archive, exist_ok=True)
    # An earlier split's configs would have the parts run its tests, not these.
    for name in os.listdir(archive):
        if re.fullmatch(r"part-\d+-of-\d+\.toml", name):
            os.remove(os.path.join(archive, name))
    configs = part_configs(tests, read_times(times_file) if times_file else {}, parts, f"count:K/{parts}")
    for part, config in enumerate(configs or [], 1):
        with open(os.path.join(archive, part_file(part, parts)), "w", encoding="utf-8") as f:
            f.write(config)
    inside = os.path.normcase(os.path.join(REPO, ""))
    symbols = [path for path in (os.path.abspath(os.path.splitext(binary)[0] + ".pdb")
                                 for name, binary in sorted(binaries.items()) if name in NEED_SYMBOLS)
               if os.path.normcase(path).startswith(inside) and os.path.isfile(path)]
    for path in symbols:
        to = os.path.join(archive, "symbols", os.path.relpath(path, REPO))
        os.makedirs(os.path.dirname(to), exist_ok=True)
        shutil.copyfile(path, to)
    print(f"   {len(tests)} tests in {len(binaries)} binaries, {len(symbols)} with debug information "
          "to share", flush=True)
    return True


def archived_partition(part, parts, archive):
    """The arguments that make `cargo nextest run` run part `part` of `parts` from the tests built
    in folder `archive` (split_archive), unpacked into the repository, whose paths the tests were
    built with. The folder alone says whether the parts split by time or by name, so they always
    split alike."""
    symbols = os.path.join(archive, "symbols")
    if os.path.isdir(symbols):
        shutil.copytree(symbols, REPO, dirs_exist_ok=True)
    config = os.path.join(archive, part_file(part, parts))
    split = ["--config-file", config] if os.path.isfile(config) else ["--partition", f"count:{part}/{parts}"]
    # Overwrite: target/ is there already, with this script's logs.
    return ["--archive-file", os.path.join(archive, "tests.tar.zst"), "--extract-to", REPO,
            "--extract-overwrite", *split]


def part_progress(output):
    """How far a part's nextest `output` got: (tests finished, tests to run, [failed test ids]),
    with None for the tests to run when it doesn't say how many, and then for those finished too
    when it shows any. Once nextest is told to stop, the tests it ends count neither as finished
    nor as failed."""
    total, done, finished, failed = None, 0, set(), []
    for line in output.splitlines():
        if total is None:
            starting = re.match(r"\s*Starting (\d+) tests? across ", line)
            total = int(starting.group(1)) if starting else None
            if FINISHED_TEST.fullmatch(line.rstrip()):
                done = None
            continue
        if re.match(r"\s*Cancell?ing due to ", line):
            break
        test = FINISHED_TEST.fullmatch(line.rstrip())
        # Another total is a nextest run that a test's own output shows.
        if not test or (test.group(3) and int(test.group(3)) != total):
            continue
        result, count, _, binary, name = test.groups()
        finished.add((binary, name))
        done = max(done or 0, int(count) if count else len(finished))
        if result not in ("PASS", "LEAK"):
            failed.append(f"{binary_target(binary)}::{short_name(name)}")
    return done, total, list(dict.fromkeys(failed))


def timed_out_steps():
    """[(step name, minutes)] for each step of this workflow run's failed jobs that GitHub stopped
    at its time limit, except one its job went on after (continue-on-error)."""
    # Only here: the other modes run without ci_cancelled.py beside this file.
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import ci_cancelled

    repo, run_id = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_RUN_ID"]
    found = []
    for job in ci_cancelled.run_jobs(repo, run_id, os.environ.get("GITHUB_RUN_ATTEMPT") or "1"):
        if job.get("conclusion") not in ("failure", "timed_out"):
            continue
        went_on = {step.get("name") for step in job.get("steps") or [] if step.get("conclusion") == "success"}
        for annotation in ci_cancelled.annotations(repo, job):
            timeout = STEP_TIMEOUT.match(annotation.get("message") or "")
            if timeout and timeout.group(1) not in went_on:
                found.append((timeout.group(1), int(timeout.group(2))))
    return list(dict.fromkeys(found))


def what_failed(report, part_logs):
    """Prints the timed-out steps and failing tests for a workflow's issue: see --what-failed."""
    try:
        steps = timed_out_steps()
    except (OSError, RuntimeError, ValueError, KeyError, TypeError, AttributeError) as e:
        print(f"::warning::Could not read this run's timed-out steps: {e}", file=sys.stderr)
        steps = []
    lines, failing = [], []
    try:
        with open(report or os.devnull, encoding="utf-8") as f:
            failing += [test["id"] for test in json.load(f)["failed_tests"]]
    except (OSError, ValueError, KeyError, TypeError):
        pass  # No report, as when the job that writes it didn't run.
    for name, minutes in steps:
        line = f"{name} timed out after {minutes} minutes"
        part = re.search(r"\(part (\d+) of (\d+)\)$", name)
        if part and 1 <= int(part.group(1)) <= int(part.group(2)) == len(part_logs):
            try:
                with open(part_logs[int(part.group(1)) - 1], encoding="utf-8", errors="replace") as f:
                    done, total, failed = part_progress(f.read())
            except OSError:
                done, total, failed = None, None, []
            if total:
                line += f", at test {done or 0:,} of {total:,}"
            elif done == 0:
                line += ", before any test started"
            failing += failed
        lines.append(line)
    sections = ["\n\n".join(lines)] if lines else []
    if failing:
        sections.append("Failing tests:\n\n" + "\n".join(f"- `{test}`" for test in dict.fromkeys(failing)))
    if sections:
        print("\n\n".join(sections))
    return 0


def applies(evidence):
    os_name = evidence.get("os") if isinstance(evidence, dict) else None
    return os_name is None or (os_name == "unix") == (os.name != "nt")


def evidence_id(evidence):
    return evidence["test"] if isinstance(evidence, dict) else evidence


def live_entry(entry):
    """A claim's live entry: its check name pattern, and the variable it needs, if any."""
    return (entry["check"], entry.get("needs")) if isinstance(entry, dict) else (entry, None)


def live_matches(pattern, name):
    return name.startswith(pattern[:-1]) if pattern.endswith("*") else name == pattern


def claim_start(claim):
    """The start of a claim's statement, to tell claims with the same id apart."""
    text = " ".join(str(claim.get("claim", "") if isinstance(claim, dict) else claim).split())
    return text if len(text) <= 70 else text[:70] + "..."


def claims_files(claims_file=None):
    """The claims files, relative to the repository: `claims_file` alone when given, else
    evidence/claims.json (when there) and every .json file in evidence/claims/ by name."""
    if claims_file:
        return [claims_file]
    has_dir = os.path.isdir(CLAIMS_DIR)
    files = ["evidence/claims.json"] if os.path.isfile(CLAIMS) or not has_dir else []
    if has_dir:
        files += [f"evidence/claims/{name}" for name in sorted(os.listdir(CLAIMS_DIR))
                  if name.endswith(".json") and os.path.isfile(os.path.join(CLAIMS_DIR, name))]
    return files


def load_claims(files):
    """[(file, number in its file, claim)] for every claim in `files`."""
    claims = []
    for name in files:
        with open(os.path.join(REPO, name), encoding="utf-8") as f:
            doc = json.load(f)
        listed = doc.get("claims") if isinstance(doc, dict) else None
        if not isinstance(listed, list):
            raise ValueError(f'{name} has no "claims" list')
        claims += [(name, number, claim) for number, claim in enumerate(listed, 1)]
    return claims


def claim_id_problems(claims):
    """Lines naming each claim whose `id` is missing, empty or shared with another claim in
    any of the files. `claims` is [(file, number in its file, claim)]."""
    problems, by_id = [], {}
    for name, number, claim in claims:
        claim_id = claim.get("id") if isinstance(claim, dict) else None
        if not isinstance(claim_id, str) or not claim_id.strip():
            problems.append(f"  {'CLAIM WITHOUT ID':<22} {name} claim {number}: {claim_start(claim)} "
                            "(give it an id no other claim has)")
        else:
            by_id.setdefault(claim_id, []).append((name, number, claim))
    for claim_id, same in by_id.items():
        if len(same) > 1:
            for name, number, claim in same:
                problems.append(f"  {'DUPLICATE CLAIM ID':<22} {claim_id} ({name}, claim {number}): "
                                f"{claim_start(claim)} (give all but one of them a new id)")
    return problems


def git(*args):
    try:
        return subprocess.run(["git", *args], cwd=REPO, capture_output=True, text=True).stdout.strip()
    except OSError:
        return ""


def tool_version(cmd):
    try:
        out = subprocess.run(cmd, capture_output=True, text=True)
        return (out.stdout or out.stderr).strip().splitlines()[0]
    except (OSError, IndexError):
        return "not found"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--live", action="store_true", help="also run scripts/live_test.py (internet, real Copilot)")
    parser.add_argument("--no-gates", action="store_true", help="skip cargo fmt --check and clippy")
    parser.add_argument("--claims", metavar="FILE",
                        help="only this claims file (default: evidence/claims.json and evidence/claims/*.json)")
    parser.add_argument("--ids-only", action="store_true",
                        help="only check that every claim has an id of its own, without running anything")
    parser.add_argument("--test-output", metavar="FILE", action="append",
                        help="match the claims against this saved `cargo test` output or nextest JUnit file "
                             "instead of running the tests; repeat it for each part's results, as "
                             "--partition's: a test that failed in any part failed")
    parser.add_argument("--test-list", metavar="FILE",
                        help="require the JUnit files passed with --test-output to run each test in "
                             "this `cargo nextest list --message-format json` file exactly once")
    parser.add_argument("--partition", metavar="SPEC",
                        help="run only this part of the tests with cargo-nextest (its --partition, as "
                             "count:1/2, or time:K/N to split them by --times) and match no claims, as "
                             "no part's results prove them all")
    parser.add_argument("--times", metavar="FILE",
                        help="with --partition time:K/N: the per-test times to split the tests by, as "
                             "--save-times writes them; without any, they split by name, as count:K/N")
    parser.add_argument("--archive", metavar="DIR",
                        help="with --partition time:K/N: run the part from the tests built and split in DIR "
                             "(its tests.tar.zst, from `cargo nextest archive`, and what --split wrote) "
                             "instead of building and listing them")
    parser.add_argument("--split", metavar="N", type=int,
                        help="only list the tests and write their split in N parts, by --times, to "
                             "--archive's folder, for its --partition runs")
    parser.add_argument("--save-times", metavar="FILE",
                        help="with --test-output: write the per-test times of the nextest JUnit files "
                             "read to FILE, for --times")
    parser.add_argument("--part-time", metavar="FILE", action="append", default=[],
                        help="with --test-output: how long a part's test step took and its timeout, to "
                             "list in the report and summary; repeat it for each part, in order")
    parser.add_argument("--ref", metavar="REF",
                        help=f"with --part-time: the git ref the run is for; on {MAIN_REF}, a line says "
                             f"when the slowest part took over {PART_MARGIN * 100:.0f}%% of its timeout")
    parser.add_argument("--gate", metavar="NAME=RESULT", action="append", default=[],
                        help="also report gate NAME, which ran elsewhere (as in another CI job), with its "
                             "result there: it passed only when RESULT is success")
    parser.add_argument("--cargo-test", action="store_true",
                        help="run the tests with `cargo test` even where cargo-nextest is installed")
    parser.add_argument("--what-failed", action="store_true",
                        help="only print this workflow run's timed-out steps and failing tests, for the "
                             "issue about main failing")
    parser.add_argument("--report", metavar="FILE",
                        help="with --what-failed: the report.json that lists the failing tests")
    parser.add_argument("--part-log", metavar="FILE", action="append", default=[],
                        help="with --what-failed: the nextest output of a part of the tests, to say how far "
                             "a timed-out part got; repeat it for each part, in order")
    args = parser.parse_args()
    if (args.report or args.part_log) and not args.what_failed:
        parser.error("--report and --part-log go with --what-failed")
    if args.what_failed:
        return what_failed(args.report, args.part_log)
    if args.partition and (args.test_output or args.cargo_test or args.live):
        parser.error("--partition runs a part of the tests with cargo-nextest: "
                     "not with --test-output, --cargo-test or --live")
    time_part = None
    if args.partition and args.partition.startswith("time:"):
        found = re.fullmatch(r"time:(\d+)/(\d+)", args.partition)
        if not found or not 1 <= int(found.group(1)) <= int(found.group(2)):
            parser.error(f"--partition {args.partition}: expected time:K/N, with K from 1 to N")
        time_part = (int(found.group(1)), int(found.group(2)))
    if args.split is not None and (args.split < 1 or not args.archive or args.partition or args.test_output):
        parser.error("--split N, with N from 1, goes with --archive, not with --partition or --test-output")
    if args.archive and not (time_part or args.split):
        parser.error("--archive goes with --split N or --partition time:K/N")
    if args.archive:
        # nextest runs in the repository, wherever this script was started.
        args.archive = os.path.abspath(args.archive)
    if args.times and not (args.split or (time_part and not args.archive)):
        parser.error("--times goes with --split N or --partition time:K/N, not with a part of an --archive, "
                     "which is split already")
    if args.save_times and not args.test_output:
        parser.error("--save-times goes with --test-output")
    if args.part_time and not args.test_output:
        parser.error("--part-time goes with --test-output")
    part_job = os.environ.get("PART_JOB")
    if part_job is not None and ("{part}" not in part_job
                                 or len(args.part_time) != len(args.test_output or [])):
        parser.error("PART_JOB, a name with {part} in it, goes with a --part-time for each --test-output")
    if args.ref is not None and not args.part_time:
        parser.error("--ref goes with --part-time")
    if args.test_list and not args.test_output:
        parser.error("--test-list goes with --test-output")
    elsewhere = {}
    for spec in args.gate:
        name, has_result, result = spec.partition("=")
        if not name.strip() or not has_result:
            parser.error(f"--gate {spec!r}: expected NAME=RESULT, as fmt=success")
        elsewhere[name.strip()] = result.strip()
    files = claims_files(args.claims)
    claims_name = ", ".join(files)
    try:
        sourced = load_claims(files)
    except (OSError, ValueError) as e:
        print(f"FAIL: can't read the claims: {e}")
        return 1
    claims = [claim for _, _, claim in sourced]

    # Claims merged from parallel branches can take the same next free id without a conflict.
    problems = claim_id_problems(sourced)
    for line in problems:
        print(line)
    if problems:
        print(f"\nFAIL: {len(problems)} claim id problem(s) in {claims_name}; nothing else was run.")
        return 1
    if args.ids_only:
        print(f"PASS: {len(claims)} claims in {claims_name}, each with an id of its own.")
        return 0
    os.makedirs(LOGS, exist_ok=True)

    gates = []
    if not (args.no_gates or args.split):
        gates.append(("fmt", *run("fmt", [cargo(), "fmt", "--check"])[:1]))
        gates.append(("clippy", *run("clippy", [cargo(), "clippy", "--all-targets", "--locked", "--", "-D", "warnings"])[:1]))
    gates += [(name, result == "success") for name, result in elsewhere.items()]
    test_env = {}
    # An archive's tests keep the target/ `cargo nextest archive` built them in.
    if os.name == "nt" and "CARGO_TARGET_DIR" not in os.environ and not args.archive:
        # A running debug agent can hold proofkin.exe open on Windows. Separate
        # test executables from it without moving Cargo's cached intermediates.
        test_env.update({
            "CARGO_TARGET_DIR": os.path.join(OUT, "cargo-target"),
            "CARGO_BUILD_BUILD_DIR": os.environ.get("CARGO_BUILD_BUILD_DIR", os.path.dirname(OUT)),
        })
    # When `claims` is itself a check, tests of workers must not wait on its slot.
    # Nor on the machine's resources: the run was admitted already, the build just used the
    # processors, and a CI runner's disk is small (see "Resource floors" in
    # docs/accounts-and-profiles.md).
    test_env["PROOFKIN_RESOURCE_FLOORS"] = "off"
    if args.split:
        with tempfile.TemporaryDirectory(prefix="proofkin-tests-") as home:
            test_env["PROOFKIN_HOME"] = home
            return 0 if split_archive(args.split, args.times, args.archive, test_env) else 1
    seconds, runner, unread, test_out = {}, "cargo test", [], ""
    part_times = read_part_times(args.part_time)
    if args.test_output:
        # Before any result is read: an earlier attempt's failures aren't this run's (#4950).
        stale = stale_parts(part_times, args.test_output, part_job) if part_job else []
        for problem in stale:
            print(f"::error::{problem['why']}", flush=True)
        rejected = {problem["file"] for problem in stale}
        current = [path for path in args.test_output if path not in rejected]
        (tests, sections, seconds), runner, unread = read_saved_results(current, args.test_list)
        unread = stale + unread
        tests_ok = not unread and not sections and all(s != "FAILED" for s in tests.values())
        if args.save_times and not stale and not (args.test_list and unread):
            save_times(args.test_output, args.save_times, part_times)
    else:
        nextest = None if args.cargo_test else nextest_version()
        if args.partition and not nextest:
            print(f"FAIL: --partition {args.partition} runs a part of the tests with cargo-nextest, "
                  "which isn't installed.")
            return 1
        with tempfile.TemporaryDirectory(prefix="proofkin-tests-") as home:
            test_env["PROOFKIN_HOME"] = home
            if nextest:
                runner = nextest
                target_dir = test_env.get("CARGO_TARGET_DIR") or os.environ.get("CARGO_TARGET_DIR") or "target"
                junits = junit_files(target_dir)
                for junit in junits:
                    if os.path.exists(junit):
                        os.remove(junit)
                partition = ["--partition", args.partition] if args.partition else []
                # nextest takes no Cargo options, as --locked, with an archive.
                locked = [] if args.archive else ["--locked"]
                if args.archive:
                    partition = archived_partition(*time_part, args.archive)
                elif time_part:
                    partition = time_partition(*time_part, args.times, test_env)
                tests, sections = {}, {}
                if partition is None:
                    with open(os.path.join(LOGS, "list.log"), encoding="utf-8", errors="replace") as f:
                        tests_ok, test_out = False, f.read()
                else:
                    tests_ok, test_out = run("test", [cargo(), "nextest", "run", *locked, "--no-fail-fast",
                                                      "--profile", NEXTEST_PROFILE, "--color", "never",
                                                      *partition],
                                             env=test_env)
                junit = next((path for path in junits if os.path.exists(path)), None)
                if junit:
                    with open(junit, encoding="utf-8", errors="replace") as f:
                        try:
                            tests, sections, seconds = parse_junit(f.read())
                        except ElementTree.ParseError as e:
                            print(f"   can't read {junit}: {e}", flush=True)
                            tests_ok = False
            else:
                tests_ok, test_out = run("test", [cargo(), "test", "--locked", "--no-fail-fast", "--color", "never"],
                                         env=test_env)
                tests, sections = parse_tests(test_out), failed_output(test_out)
    if args.partition and not tests:
        # Nothing for the claims to be matched on, as when the tests didn't build.
        tests_ok = False
    gates.append(("tests", tests_ok))
    failed_tests = [{"id": t, "output": sections.get(t, [])}
                    for t in dict.fromkeys([*sections, *(t for t, s in tests.items() if s == "FAILED")])]
    slowest_tests = slowest(seconds)

    if args.partition:
        # A part's results prove only some of the claims: they are matched on every part's
        # results together (--test-output, once for each part's JUnit file).
        print()
        print_tests(failed_tests, tests_ok, runner, test_out, unread, slowest_tests)
        print_failed_gates(gates, elsewhere)
        part_ok = all(ok for _, ok in gates)
        passed = sum(s == "ok" for s in tests.values())
        print(f"\n{'PASS' if part_ok else 'FAIL'}: {passed}/{len(tests)} tests passed in part {args.partition}; "
              "the claims are matched on every part's results (--test-output, once for each).")
        return 0 if part_ok else 1

    live = None
    if args.live:
        built, _ = run("build", [cargo(), "build", "--locked"])
        gates.append(("build", built))
        results_file = os.path.join(OUT, "live_results.json")
        if os.path.exists(results_file):
            os.remove(results_file)
        live_ok, _ = run("live", [sys.executable, os.path.join("scripts", "live_test.py")],
                         env={"P2P_LIVE_RESULTS": results_file})
        gates.append(("live", live_ok))
        live = {}
        if os.path.exists(results_file):
            with open(results_file, encoding="utf-8") as f:
                live = {r["check"]: r["ok"] for r in json.load(f)}
        if os.environ.get("PROOFKIN_LIVE_WORKIQ"):
            workiq_file = os.path.join(OUT, "live_workiq_results.json")
            if os.path.exists(workiq_file):
                os.remove(workiq_file)
            workiq_ok, _ = run("live-workiq", [sys.executable, os.path.join("scripts", "live_workiq.py")],
                               env={"P2P_LIVE_RESULTS": workiq_file})
            gates.append(("live-workiq", workiq_ok))
            if os.path.exists(workiq_file):
                with open(workiq_file, encoding="utf-8") as f:
                    live.update({r["check"]: r["ok"] for r in json.load(f)})

    # Match evidence to claims.
    used_tests, used_live, report_claims = set(), set(), []
    for claim in claims:
        items, proven, pending = [], True, False
        for ev in claim.get("tests", []):
            test_id = evidence_id(ev)
            if not applies(ev):
                items.append({"kind": "test", "id": test_id, "status": "n/a on this OS"})
                continue
            status = tests.get(test_id, "missing")
            used_tests.add(test_id)
            items.append({"kind": "test", "id": test_id, "status": "pass" if status == "ok" else status.lower()})
            proven &= status == "ok"
        for entry in claim.get("live", []):
            pattern, needs = live_entry(entry)
            if live is None or (needs and not os.environ.get(needs)):
                status = "not run" if live is None else f"not run (needs {needs})"
                items.append({"kind": "live", "id": pattern, "status": status})
                pending = True
                continue
            hits = [name for name in live if live_matches(pattern, name)]
            used_live.update(hits)
            ok = bool(hits) and all(live[h] for h in hits)
            items.append({"kind": "live", "id": pattern, "status": "pass" if ok else ("fail" if hits else "missing")})
            proven &= ok
        if not claim.get("tests") and not claim.get("live"):
            proven = False
        status = "unproven" if not proven else ("proven (live not run)" if pending else "proven")
        report_claims.append({**{k: claim[k] for k in ("id", "area", "claim")}, "status": status, "evidence": items})

    orphan_tests = sorted(t for t in tests if t not in used_tests and not t.startswith("doc::"))
    orphan_live = sorted(n for n in (live or {}) if n not in used_live)
    unproven = [c["id"] for c in report_claims if c["status"] == "unproven"]
    gates_ok = all(ok for _, ok in gates)
    ok = gates_ok and not unproven and not orphan_tests and not orphan_live

    meta = {
        "result": "PASS" if ok else "FAIL",
        "date_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%SZ"),
        "commit": git("rev-parse", "--short", "HEAD") + (" (uncommitted changes)" if git("status", "--porcelain") else ""),
        "platform": f"{platform.system()} {platform.release()} {platform.machine()}",
        "rustc": tool_version(["rustc", "--version"]),
        "copilot_cli": tool_version(["copilot", "--version"]) if args.live else "not used",
        "live": "run" if args.live else "not run (python scripts/evidence.py --live)",
        "test_runner": runner,
        "tests_run": len(tests),
        "tests_passed": sum(s == "ok" for s in tests.values()),
        "live_checks": len(live or {}),
        "live_passed": sum(bool(v) for v in (live or {}).values()),
    }
    report = {"meta": meta, "gates": [{"gate": g, "ok": o} for g, o in gates], "claims": report_claims,
              "orphan_tests": orphan_tests, "orphan_live_checks": orphan_live, "failed_tests": failed_tests,
              "slowest_tests": slowest_tests, "unread_test_outputs": unread,
              "part_times": part_times, "part_margin": margin_line(part_times, args.ref)}
    with open(os.path.join(OUT, "report.json"), "w", encoding="utf-8") as f:
        json.dump(report, f, indent=1)
    with open(os.path.join(OUT, "report.md"), "w", encoding="utf-8") as f:
        f.write(render_markdown(report))
    with open(os.path.join(OUT, "summary.md"), "w", encoding="utf-8") as f:
        f.write(render_summary(report))

    print()
    for claim in report_claims:
        print(f"  {claim['status']:<22} {claim['id']:<7} {claim['claim'][:90]}")
    print_tests(failed_tests, tests_ok, runner, test_out, unread, slowest_tests)
    for line in markdown_parts(report):
        print(f"  {line}".rstrip())
    for name in orphan_tests:
        print(f"  ORPHAN TEST            {name} (add it to a claim, in a claims file of its own in evidence/claims/)")
    for name in orphan_live:
        print(f"  ORPHAN LIVE CHECK      {name} (add it to a claim, in a claims file of its own in evidence/claims/)")
    print_failed_gates(gates, elsewhere)
    print(f"\n{meta['result']}: {len(report_claims) - len(unproven)}/{len(report_claims)} claims proven, "
          f"{meta['tests_passed']}/{meta['tests_run']} tests passed"
          + (f", {meta['live_passed']}/{meta['live_checks']} live checks passed" if live is not None else "")
          + f". Report: {os.path.relpath(os.path.join(OUT, 'report.md'), REPO)}")
    return 0 if ok else 1


def print_tests(failed_tests, tests_ok, runner, test_out, unread, slowest_tests):
    """Prints each failed test with its output, each saved test results file that couldn't be
    read, the end of the runner's log when it ran no tests, and the slowest tests."""
    for failed in failed_tests:
        print(f"  TEST FAILED            {failed['id']}")
        for line in failed["output"][:30]:
            print(f"    {line}")
    for problem in unread:
        print(f"  NO TEST RESULTS        {problem['file']}: {problem['why']}")
    if not tests_ok and not failed_tests and not unread:
        print(f"  TEST FAILED            {runner} did not run its tests; end of its log:")
        for line in test_out.splitlines()[-40:]:
            print(f"    {line}")
    if slowest_tests:
        print(f"\n  The {len(slowest_tests)} slowest tests:")
        for test in slowest_tests:
            print(f"  {test['seconds']:>9.2f} s  {test['id']}")
        print()


def print_failed_gates(gates, elsewhere):
    """Prints each gate that failed, with where to read why: its log, or for one that ran
    elsewhere (--gate), its result there."""
    for gate, gate_ok in gates:
        if gate_ok:
            continue
        if gate in elsewhere:
            print(f"  GATE FAILED            {gate} (it ran elsewhere: {elsewhere[gate] or 'no result'})")
        else:
            print(f"  GATE FAILED            {gate} (see target/evidence/logs/{gate}.log)")


def markdown_head(report, title):
    """The title with the result, the meta table and the gates."""
    meta = report["meta"]
    return [
        f"# proofkin {title}: {meta['result']}",
        "",
        "| | |", "| --- | --- |",
        *[f"| {k.replace('_', ' ')} | {v} |" for k, v in meta.items() if k != "result"],
        "",
        "## Gates", "",
        "| Gate | Result |", "| --- | --- |",
        *[f"| {g['gate']} | {'pass' if g['ok'] else '**FAIL**'} |" for g in report["gates"]],
        "",
    ]


def markdown_parts(report):
    """How long each part's test step took against its timeout (--part-time), with margin_line's
    line; nothing for a run that isn't in parts."""
    if not report.get("part_times"):
        return []
    lines = ["## Time of each part", "", "| Part | Time | Step timeout | Used |", "| --- | --- | --- | --- |"]
    for part in report["part_times"]:
        name = f"{part['part']} of {part['of']}"
        if part["seconds"] is None:
            lines.append(f"| {name} | not recorded | | |")
            continue
        used = part["seconds"] / (part["timeout_minutes"] * 60)
        lines.append(f"| {name} | {duration(part['seconds'])} | {part['timeout_minutes']:g} min | {used:.1%} |")
    lines.append("")
    if report.get("part_margin"):
        lines += [report["part_margin"], ""]
    return lines


def markdown_claim_evidence(claim):
    lines = [f"### {claim['id']}: {claim['claim']}", ""]
    lines += [f"- {e['kind']} `{e['id']}`: {e['status']}" for e in claim["evidence"]]
    lines.append("")
    return lines


def markdown_tests(report):
    """The saved test results that couldn't be read, the failed tests with the first 30 lines of
    their output, and the slowest tests."""
    lines = []
    if report.get("unread_test_outputs"):
        lines += ["## Test results not read", ""]
        lines += [f"- `{problem['file']}`: {problem['why']}" for problem in report["unread_test_outputs"]]
        lines.append("")
    if report.get("failed_tests"):
        lines += ["## Failed tests", ""]
        for failed in report["failed_tests"]:
            lines += [f"### `{failed['id']}`", "", "```", *failed["output"][:30], "```", ""]
    lines += ["## Slowest tests", ""]
    if report.get("slowest_tests"):
        lines += ["| Test | Seconds |", "| --- | --- |",
                  *[f"| `{t['id']}` | {t['seconds']:.2f} |" for t in report["slowest_tests"]], ""]
    else:
        lines += ["Not timed: `cargo test` doesn't time each test (cargo-nextest does).", ""]
    return lines


def render_markdown(report):
    lines = [
        *markdown_head(report, "evidence report"),
        *markdown_parts(report),
        "## Claims", "",
        "| Claim | Area | Status | Statement |", "| --- | --- | --- | --- |",
        *[f"| {c['id']} | {c['area']} | {c['status'] if c['status'] != 'unproven' else '**unproven**'} | {c['claim']} |"
          for c in report["claims"]],
        "",
        "## Evidence per claim", "",
    ]
    for claim in report["claims"]:
        lines += markdown_claim_evidence(claim)
    lines += markdown_tests(report)
    if report["orphan_tests"] or report["orphan_live_checks"]:
        lines += ["## Evidence not tied to a claim", ""]
        lines += [f"- test `{t}`" for t in report["orphan_tests"]]
        lines += [f"- live check `{t}`" for t in report["orphan_live_checks"]]
        lines.append("")
    return "\n".join(lines)


def plural(count, word):
    return f"{count} {word}{'' if count == 1 else 's'}"


def render_summary(report):
    """A short report for CI's run summary page, which takes at most 1024 KB: the gates, the
    claims counted by status with only the unproven ones in full, the failed and slowest
    tests, and how much evidence isn't tied to a claim. report.md has everything."""
    counts = {}
    for claim in report["claims"]:
        counts[claim["status"]] = counts.get(claim["status"], 0) + 1
    unproven = [c for c in report["claims"] if c["status"] == "unproven"]
    lines = [
        *markdown_head(report, "evidence summary"),
        *markdown_parts(report),
        "## Claims", "",
        "| Status | Claims |", "| --- | --- |",
        *[f"| {status if status != 'unproven' else '**unproven**'} | {count} |"
          for status, count in counts.items()],
        "",
    ]
    if unproven:
        lines += ["## Claims not proven", ""]
        for claim in unproven:
            lines += markdown_claim_evidence(claim)
    else:
        lines += [f"Every claim is proven ({plural(len(report['claims']), 'claim')}).", ""]
    lines += markdown_tests(report)
    lines += ["## Evidence not tied to a claim", ""]
    orphans, orphan_live = len(report["orphan_tests"]), len(report["orphan_live_checks"])
    if orphans or orphan_live:
        lines += [f"{plural(orphans, 'test')} and {plural(orphan_live, 'live check')} prove no claim; "
                  "the full report names them.", ""]
    else:
        lines += ["None: every test and live check proves a claim.", ""]
    artifact = "evidence-report-windows" if os.name == "nt" else "evidence-report"
    lines += ["---", "",
              f"The full report, every claim with its evidence, is `report.md` in the run's `{artifact}` artifact.",
              ""]
    return "\n".join(lines)


if __name__ == "__main__":
    # Report failures even on legacy console encodings; the logs stay UTF-8.
    sys.stdout.reconfigure(errors="backslashreplace")
    sys.exit(main())
