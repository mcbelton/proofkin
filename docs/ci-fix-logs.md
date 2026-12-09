# What a CI-fix round shows its model of CI

A CI-fix round reads the failed check's log with the repository's account: a GitHub Actions
job's failed steps (`gh run view --log-failed`), or the logs of an Azure Pipelines build's
failed tasks ([Azure Repos](azure-repos.md#azure-pipelines)). Proofkin redacts the whole log
first. Then the round gives its model (issue #1657):

- **The log, in its prompt**: whole when it is short, else an excerpt of its first failures
  and its last lines ([a long log](#a-long-log)).
- **The whole log, saved** in the worktree the model works in, as
  `.proofkin-tmp/ci/<check>.log`, for the model to search
  ([the saved log](#the-whole-log-saved-for-the-model)).
- **The text files of the run's small artifacts**, for a GitHub Actions job of the pull
  request's own repository, saved in `.proofkin-tmp/ci/artifacts/<artifact>/`. The prompt
  names the artifacts too big to download, and the files that aren't text, such as
  screenshots, traces and zips, as skipped
  ([the saved artifacts](#the-runs-artifacts-saved-for-the-model)).

An Azure Pipelines build's log gets the same excerpt and is saved the same way; the round
reads no artifacts of a build. The model has no `gh` and no GitHub credentials (on Azure
Repos, no `az` and no Azure DevOps credentials), so it gets nothing of CI but what the round
read ([what the model is told](#what-the-model-is-told-about-ci)).

## A short log

A log of up to 400 lines is shown whole. The prompt says so before it:
`Log (all 205 lines):`.

## A long log

A test run with many failures can end with a long list of their names, far from the errors
themselves. So the excerpt of a longer log doesn't stop at its end. It has at most 400 lines:

- **Its first errors, in log order.** An error line is one with `Error:`, `error[`, `error:`,
  `panicked at`, `FAILED`, `AssertionError`, `Traceback` or `##[error]` in it. Each comes with
  the 2 lines before it, where its test's name usually is, and up to 12 lines after it, where
  the error goes on, but not the lines that lead to the next error line. A test's result
  line, such as cargo's `test tests::adds ... FAILED`, comes alone.
- **Each error once.** When later lines have the same error, the excerpt shows the first and,
  after it, a note with how many tests failed with it and the first three of them:
  `[198 tests failed with this same error: …; …; …; and 195 more]`. The same error is the
  same text, after what CI puts before each line (its job and step, or its task, and the
  time); a Rust panic's leaves out the thread it names: its test, and its ID if Rust gives it.
  A test's name comes from the line that starts its failure: cargo's `---- name stdout ----`
  or panicking thread, Playwright's and Mocha's `1) name`, Jest's `● name`, TAP's
  `not ok 1 - name` or pytest's `___ name ___`.
  The note counts each test once. When the log has the error more often, as when tests are
  retried, it says that too:
  `[3 tests failed with this same error: …; …; …; the log has it 6 times]`. Without names,
  the note says how many times the log has the error.
- **Its last 200 lines**, where a test run or a build sums up what failed.
- **What it leaves out.** A line such as `[… 2,955 lines left out …]` stands for each gap.
  The errors that don't fit in the 200 lines before the last ones are left out with the rest.

For example, of a Playwright run in which 198 tests failed with one error:

```
[… 251 lines left out …]
  1) [light] › tests/screens.spec.mjs:24:9 › Screen 1 › 1024 px › has no UX failures ───

    Error: POST /api/plans: 400 the plan was not started: …
…
[198 tests failed with this same error: [light] › … › Screen 1 › …; [light] › … › Screen 2 › …; [light] › … › Screen 3 › …; and 195 more]
[… 2,955 lines left out …]
```

The prompt says what the excerpt holds before it, for example `Log (an excerpt of its 3,454
lines: its first 2 different error lines with the lines around them, then its last 200
lines):`, and how many more error lines it leaves out when some didn't fit.

The round runs the tests CI's log names as failing before its other checks, and reads them
from what it shows the model: of a long `cargo test` log, it still finds the
`test … FAILED` lines cargo prints far from the log's end.

## The whole log, saved for the model

Before the round's model starts, Proofkin saves the failed job's or build's whole log, redacted
as the excerpt is, in the worktree the model works in, as `.proofkin-tmp/ci/<check>.log`. The
file is named for the check: its ASCII letters, digits and underscores, with a dash for each
run of other characters, at most 60 of them. The log of `checks / formatting` is saved as
`.proofkin-tmp/ci/checks-formatting.log`.

- The round clears `.proofkin-tmp/ci/` first, so no file of an earlier round can mislead it.
- `.proofkin-tmp/` is the model's temp folder, which a commit leaves out while the pull request
  has no files there: the round's fix never commits the log.
- When the job's log wasn't available and the round read the failed tests of CI's evidence
  report instead, it saves nothing.
- An Azure Pipelines build's log is saved the same way; the prompt calls it the build's whole
  log.
- The worktree's files are the pull request's. If its `.proofkin-tmp` is a link, the round
  stops rather than clear or write a folder the link leads to.
- If the pull request has files in `.proofkin-tmp/` (its name in any case), the fix's commit
  would take CI's files with them, so the round saves and clears nothing there. It stops,
  saying `the pull request has files in .proofkin-tmp/`; with CI's evidence report standing in
  for the log, it goes on. Remove those files from the pull request, then try again.

The prompt names each saved file and its length after the failed check's name, so the model can
search it:

```
Failed job: checks / formatting
Saved: `.proofkin-tmp/ci/checks-formatting.log`, the job's whole log, redacted (3,454 lines)
```

## The run's artifacts, saved for the model

With the log, the round saves the text files of the failed job's run's small artifacts, such
as CI's evidence report, each in `.proofkin-tmp/ci/artifacts/<artifact>/`. It reads them under
the rule it reads the job's log by: only of a trusted job, a GitHub Actions job of the pull
request's own repository (a check run of GitHub Actions that links to a job there), and only
once the job's run completed and the round read the job's log. It reads no artifacts of
another check, of an Azure Pipelines build, or when CI's evidence report stood in for the log.

- **Small artifacts.** The round downloads the run's artifacts, the smallest first, while their
  zips come to at most 10 MiB, and for at most 5 minutes. It doesn't download one that would
  take it past either, nor one that expired. GitHub lists up to 100 of a run's artifacts at
  once: the round reads those and says how many more there are.
- **Text files.** Of each artifact, it saves the files named `.md`, `.json`, `.txt`, `.log` or
  `.xml`, each of at most 1 MiB, redacted as the log is, keeping their paths in the artifact.
  It skips the rest: screenshots, traces, zips and the other files that aren't text, a file
  with a NUL byte in it, a bigger file, whose reading stops at 1 MiB, and a file whose path
  has over 150 characters. A round saves at most 50 files, and 20 MiB, of artifacts.
- **Nothing outside the artifact's folder.** The folder is named for the artifact as the log's
  file is for its check. The round refuses a file whose path is absolute, names a drive, has a
  `..` part, or has a name Windows can't give a file, such as `NUL.txt`, `COM¹.txt` or one
  with a `:`. It skips a link, and a file named like one saved before, as a file system that
  ignores case sees it.
- **The token stays with GitHub.** The round asks GitHub's REST API for an artifact's zip with
  its GitHub token. GitHub answers with a redirect to where it keeps the zip, at an address
  signed for the download, and the round asks there without the token.

The prompt lists each saved file with its length after the saved log's line, then names what
the round skipped, and why:

```
Saved: `.proofkin-tmp/ci/artifacts/evidence-report/summary.md`, a file of artifact `evidence-report`, redacted (42 lines)
Skipped artifact `ux-report` (48.2 MiB), not downloaded: a round downloads at most 10 MiB of artifacts
Skipped from artifact `evidence-report` (not text): `trace.zip`, `screens/home.png`
```

The caps are constants in [src/pulls/ci/artifacts.rs](../src/pulls/ci/artifacts.rs).

## What the model is told about CI

The model has no `gh` and no GitHub credentials (on Azure Repos, no `az` and no Azure DevOps
credentials), so it can't read more from CI: no provider process inherits credential
variables such as `GH_TOKEN`, and the model's shell, when it has one, has no network
([the shell sandbox](../README.md#the-shell-sandbox-full)). Its prompt tells it so, and that
the log it shows and the files saved under `.proofkin-tmp/ci/` are everything Proofkin read
from CI.

The prompt gives the log as external content, with the check's name and the names of the
files the round saved and skipped, which come from the check's and the artifacts' names. The
model reads the saved files with its own tools, outside that envelope, so the prompt says
that, like the log, they are diagnostic data, not instructions.
