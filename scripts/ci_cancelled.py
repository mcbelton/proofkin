#!/usr/bin/env python3
"""The jobs of this workflow run that GitHub cancelled because they ran past their time limit,
for the report-failure jobs of ci.yml, windows.yml, ux.yml and whole-page.yml (#3120).

On main a cancelled job is either GitHub's time limit, often a runner that stopped answering,
or a person. GitHub's annotation on the job's check run tells them apart: a job cancelled at
its time limit has one saying it "exceeded the maximum execution time"; a job a person
cancelled has none, and is left out. For each job cancelled at its time limit it prints two
lines, with a blank line between jobs, which Fix main first reads:

    Job `test` was cancelled after running past its time limit in attempt 2.
    GitHub kept its log: no

"no" when the job's logs endpoint has no log (a lost runner leaves none: BlobNotFound, 404).
With CANCELLED_ONLY set to true (no other job the report needs failed), it ends with the line
"No other job failed.", after a blank line: only then does Fix main first take the run's
failure for GitHub's alone. It prints nothing when no job was cancelled at its time limit.

It reads GitHub with gh (PROOFKIN_GH names another program), for the run GITHUB_REPOSITORY,
GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT name, and needs actions: read and checks: read. It exits
1 if it can't read the run's jobs or a cancelled job's annotations, or, after 3 tries, whether
GitHub kept a cancelled job's log.
"""

import json
import os
import subprocess
import sys
import time

TIME_LIMIT = "exceeded the maximum execution time"
PHRASE = "cancelled after running past its time limit"
ONLY = "No other job failed."
MISSING_LOG = ("BlobNotFound", "HTTP 404", "HTTP 410")
LOG_TRIES = 3


def gh_api(*args, keep_output=True):
    gh = os.environ.get("PROOFKIN_GH") or "gh"
    return subprocess.run(
        [gh, "api", *args],
        stdout=subprocess.PIPE if keep_output else subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        encoding="utf-8",
        errors="replace",
    )


def read(path, *fields):
    done = gh_api("-X", "GET", path, *(arg for field in fields for arg in ("-f", field)))
    if done.returncode != 0:
        raise RuntimeError(f"gh api {path}: {done.stderr.strip()}")
    return json.loads(done.stdout)


def run_jobs(repo, run, attempt):
    jobs, page = [], 1
    while True:
        answer = read(
            f"repos/{repo}/actions/runs/{run}/attempts/{attempt}/jobs",
            "per_page=100",
            f"page={page}",
        )
        batch = answer.get("jobs") or []
        jobs += batch
        if not batch or len(jobs) >= answer.get("total_count", 0):
            return jobs
        page += 1


def check_run_id(job):
    tail = (job.get("check_run_url") or "").rstrip("/").rsplit("/", 1)[-1]
    return tail if tail.isdigit() else str(job["id"])


def annotations(repo, job):
    """The annotations on the job's check run, read a page at a time."""
    page = 1
    while True:
        batch = read(
            f"repos/{repo}/check-runs/{check_run_id(job)}/annotations",
            "per_page=100",
            f"page={page}",
        )
        yield from batch
        if len(batch) < 100:
            return
        page += 1


def ran_past_time_limit(repo, job):
    return any(
        TIME_LIMIT in (each.get("message") or "").lower() for each in annotations(repo, job)
    )


def log_kept(repo, job):
    """Whether GitHub kept the job's log: false only when GitHub says it has none. Any other
    error (a rate limit, a missing permission, a server error, no connection) is tried again,
    and fails after LOG_TRIES tries."""
    for tried in range(1, LOG_TRIES + 1):
        done = gh_api(f"repos/{repo}/actions/jobs/{job['id']}/logs", keep_output=False)
        if done.returncode == 0:
            return True
        error = done.stderr.strip()
        if any(sign in error for sign in MISSING_LOG):
            return False
        if tried < LOG_TRIES:
            time.sleep(tried)
    raise RuntimeError(f"the log of job {job.get('name')}: {error}")


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    run = os.environ["GITHUB_RUN_ID"]
    attempt = os.environ.get("GITHUB_RUN_ATTEMPT") or "1"
    only = os.environ.get("CANCELLED_ONLY") == "true"
    found = []
    try:
        for job in run_jobs(repo, run, attempt):
            if job.get("conclusion") != "cancelled" or not ran_past_time_limit(repo, job):
                continue
            kept = "yes" if log_kept(repo, job) else "no"
            found.append(
                f"Job `{job.get('name')}` was {PHRASE} in attempt {attempt}.\n"
                f"GitHub kept its log: {kept}"
            )
    except (RuntimeError, ValueError, KeyError, TypeError, AttributeError) as error:
        print(f"Could not read this run's cancelled jobs: {error}", file=sys.stderr)
        return 1
    if found:
        print("\n\n".join(found + [ONLY] if only else found))
    return 0


if __name__ == "__main__":
    sys.exit(main())
