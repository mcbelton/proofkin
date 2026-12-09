---
squad: devboxes
checks: ci
verify: fmt, clippy
wait: overlapping
pr_labels: windows
---
- Steps run on `#devboxes:proofkin`.
- Checks run in CI: each step runs `verify=fmt,clippy`; the pull request's CI runs the
  whole suite and the claims gate (`python scripts/evidence.py`).
- Every pull request gets the `windows` label (`pr_labels:`), so the Windows tests run on
  it and pass before the boss merges it.
- A plan waits (`wait:`) for the running plans and open pull requests that change the same
  files.
- Each step runs only the tests it adds or changes, by name, never the whole suite.
- A change gets steps that each change one area (the Rust code in `src/`, the web UI in
  `ui/`, the docs), then an independent review against its issue's **Done when**, on
  another peer than the one that did the work, then its pull request.
