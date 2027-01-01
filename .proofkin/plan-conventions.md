---
squad: devboxes
checks: ci
verify: fmt, clippy
wait: overlapping
fan_in_timeout: 45m
pr_labels: windows
shared: README.md, CHANGELOG.md, docs/**, tests/settings.test.cjs
---
- Steps run on `#devboxes:proofkin`.
- Checks run in CI: each step runs `verify=fmt,clippy`; the pull request's CI runs the
  whole suite and the claims gate (`python scripts/evidence.py`).
- Every pull request gets the `windows` label (`pr_labels:`), so the Windows tests run on
  it and pass before the boss merges it.
- A plan waits (`wait:`) for the running plans and open pull requests that change the same
  files.
- Implementation steps run only the tests they add or change, by name, never the whole suite. A
  step that changes `ui/` or `tests/*.cjs` also runs `node scripts/page-tests.mjs` once after its
  last edit, as does the review step: every test of the page that needs nothing but node, in
  about two minutes, without a build.
- New tests go in a file of their own area, not in `tests/ui.rs`, `tests/pull_reviews.rs` or
  `tests/agents.rs`, where almost every pull request meets another: a module's own tests beside
  it, a page test in its `tests/*.test.cjs`. Only the few lines that run such a file go there.
- A change gets steps that each change one area (the Rust code in `src/`, the web UI in
  `ui/`, the docs), then an independent review against its issue's **Done when**, on
  another peer than the one that did the work, then its pull request.
- A step that only changes docs (Markdown in `docs/`, `README.md` and other `.md` files) runs
  with `model=claude-sonnet-5.5`. Steps that change code, the web UI or tests, and review steps,
  keep the default model: each claude-opus-5.5 run costs 15 premium requests.
- This repository has no CHANGELOG.md, and no step adds one: release notes are written from the
  merged pull requests and their issues (`proofkin release notes`). A docs step changes the page
  in `docs/` of the area it documents, or adds a page for a new area. It changes `README.md`, the
  short front page, only to add a new area's entry and its link (#3205). (`shared:` still names
  CHANGELOG.md so that plans drafted before this rule don't wait on each other.)
- Each step is sized to finish within about an hour of the model's time: one Copilot run stops
  after an hour and goes on in another attempt, which costs again. Split a large change into
  steps by area or by part, and give a step that may still run longer `attempts=3`.
- A review step gets `attempts=2`: a whole-change review often passes the model's hour, and with
  one attempt that fails the plan (#2490).
- A review step fixes what it finds and reports what it changed. One told to change nothing can't
  get past a check that fails on the work it reviews, so the plan ends there and its findings go
  nowhere (#2531).
- Put this in every review step's prompt: Make all edits first. Check once after your last edit:
  name the claims' tests and the tests of the files you changed in one `run_check` call, across
  all targets. Skip tests earlier steps already passed on files you didn't change. The runtime
  checks the final tree after you, and the pull request's CI runs the whole suite (#3800).
- Keep pull requests small: one issue each, about 1,500 changed lines at most with its tests,
  lock files and generated files left out. Each review round of a large one takes hours, and while
  it is open it conflicts with what merges. Another open issue joins a plan only when both change
  the same few lines. Don't add issues because they are in the same area, and don't ask whether to:
  they get plans of their own.
- An issue that needs more gets several pull requests in the plan, each one useful, tested and
  green by itself. Side by side where they change different files, else one after the other, the
  next from `main` once the one before has merged.
- A change to a rule on untrusted or unrelated text, responsible AI, privacy, compliance, or
  showing and posting updates `docs/trust.md` in the same change.
- Run steps in parallel where nothing ties them. Independent parts that can go in separate
  pull requests run as separate chains side by side, each with its own pull request. Parts of
  one pull request that don't need each other's work (code in one area, the web UI, the docs)
  get a step each with no `after` between them, then a fan-in step on a light model
  (`after a,b,c apply=a,b,c model=claude-haiku-5.5 effort=low timeout=45m`) joins their work in
  one branch (#2309). It gets at least `timeout=45m` (`fan_in_timeout:`), plus 5 minutes for each
  branch past three: a fan-in of N branches needs at least fan_in_timeout + 5m x max(0, N - 3).
  Joins on a busy worker have a p90 of 28.7 minutes, so 15 to 20 minutes fails about one in ten,
  and each timeout runs the whole join again (#3827).
  A fan-in escalates to the code model after a failed check or a timeout.
  The review applies the fan-in, and the pull request step follows the review.
  Steps that build on each other's work stay in order (`after`, with `apply=`).
- An overlap only in shared files (`shared:`: README.md, the docs in `docs/`, and
  `tests/settings.test.cjs`, whose dialog list every web UI change adds to) holds no plan: updating
  a pull request's branch resolves conflicts there, so plans don't wait hours for each other's docs.
