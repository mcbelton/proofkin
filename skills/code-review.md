---
name: code-review
description: Reviewing a change, or answering the review comments on one, as a second pair of eyes that runs the code, with inline threads only for real findings
---
# Review a change

**When it applies**: you review a pull request or a diff, or you answer the review comments
on one. **What it checks**: the change's correctness, tests, security and privacy, and
whether each comment holds against the code and the tests.

## Review

1. Read the whole diff, every commit in it (including those a CI fix, a merge or a review
   round added later), and enough of the surrounding code to understand it.
2. Check correctness first: logic errors, edge cases (empty, null, large, concurrent), error handling, resource leaks.
3. Check that the tests cover the change and would fail without it.
4. Check security and privacy basics: input validation, authorization, secrets, personal data in logs.
5. Run the tests yourself.

## Threads

- Open an inline thread only for a real finding: a bug, a missing test, a security or
  privacy problem, or a break for a caller. Put it on the lines it is about, with a
  concrete fix. Don't open threads for praise, nits, questions the code answers or style
  the project's tooling already enforces.
- One thread per finding. Don't repeat a thread that is already open.
- Never duplicate what a running round is doing. While a CI-fix round, a merge of the base
  or a review round works on the pull request (its card or a pending `proofkin` status
  says so), don't post the failure it is fixing and don't push a fix of your own. Wait for
  its commit, then review that.

## Answering a comment

Judge each comment against the code and the tests before you fix or resolve it. Read the
lines it is about, the code they reach and the tests that cover them, and reproduce the
problem when you can.

- **It holds**: fix it, run the checks and tests the fix touches, push the fix, then
  resolve the thread with the commit.
- **It was already fixed**: resolve the thread only with the commit on the branch that
  fixed it and the check that proves it.
- **It doesn't hold**: answer with your reasons and the evidence (the test, the line), and
  leave the thread open for its author.

Never resolve a person's thread without a fix or evidence.

## Output
Findings ordered by severity (blocking, should fix, nit), each with file and line and a concrete suggestion. End with a verdict: "Approve", or "Changes needed" with the blocking items.
