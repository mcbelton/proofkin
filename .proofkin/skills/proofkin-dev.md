---
name: proofkin-dev
description: Conventions and checks for changing the Proofkin repository, its Rust agent runtime and its web UI
---
# Changing Proofkin

Proofkin is one Rust crate with a web UI of plain HTML, CSS and JavaScript that the binary
includes with `include_str!`. Integration tests are in `tests/*.rs`, unit tests in
`#[cfg(test)]` modules, and the web UI's node tests in `tests/*.test.cjs`.

## Where the code is
- `src/main.rs` is the command line. Its commands are in `src/main/`, which it includes by
  `#[path]`: they belong to the binary, not the library.
- Plans: `src/plan.rs` and its parts in `src/plan/`; drafting a plan: `src/plan_draft.rs`.
- Agents and their tasks: `src/agent/`. Pull request steps: `src/pulls.rs` and `src/pulls/`.
  Tracking plans on GitHub: `src/tracker/`.
- The model's sandbox and its permission checks: `src/llm/policy.rs` and `src/llm/copilot/`.
- The web UI's server is `src/ui.rs`, with its API in `src/ui/`. The page is `ui/index.html`
  and `ui/app.css`. Its script `/app.js` is the parts in `ui/app/`, which `src/ui.rs` joins
  in their names' order. Other screens have their own scripts, such as `ui/develop.js` and
  `ui/plan-graph.js`. A new file in `ui/` needs a route in `src/ui.rs` and a script tag in
  `ui/index.html`: the node tests read the files directly, so they don't catch a missing
  route.

## Building and checking
- Build and run tests in your shell, in your workspace. Run only the tests you add or
  change, by name (`cargo test --locked --lib <module>::<test>`, or
  `cargo test --locked --test agents <test>` for one in `tests/agents.rs`), never the whole
  suite: it takes 10 to 15 minutes, and the pull request's CI runs it.
- If Proofkin refuses your shell commands, say so in your report and leave the tests to the
  checks below. Keep working by reading and editing files.
- When you finish, the folder's owner runs the checks your step names on your work, and you
  get their output in your next attempt if one fails:
  - fmt: `cargo fmt --check`;
  - clippy: `cargo clippy --all-targets --locked -- -D warnings`;
  - changed: the tests your change adds or edits, and the unit tests of the files under
    `src/` it changes (`src/changed_tests.rs`);
  - test: `cargo test --locked`;
  - claims: `python scripts/evidence.py --no-gates`. Every test must pass and be in a claim,
    and every claim's tests must exist.
- `node --check ui/<file>.js` checks a script's syntax. A node test loads the page's script
  with `tests/app-loader.cjs`, so keep top-level helpers in `ui/app/` as `function`
  declarations, not `const` arrows, or the loader won't find them. A Rust test in
  `tests/ui.rs` runs each node test file with `node`; that Rust test goes in the claim.
- Don't add dependencies: builds are `--locked` and offline.
- Write code rustfmt leaves as it is: 4-space indentation, lines up to 100 columns, trailing
  commas in multi-line lists, sorted `use` lists.

## Tests and claims
- Name each new test for what it proves, and put it in a claim: in `evidence/claims.json`,
  or in a claims file of its own in `evidence/claims/`. `scripts/evidence.py` reads both.
- Test ids are `<target>::<path>`: `ui::my_test` for `tests/ui.rs`, `agents::my_test` for
  `tests/agents.rs`, and `lib::shares::my_test` for a unit test in `src/shares.rs` (leave out
  `::tests`).
- CI runs on Linux for every pull request (`.github/workflows/ci.yml`). The Windows tests
  (`.github/workflows/windows.yml`) run on main, and on a pull request labeled `windows`.
  Keep paths and line endings portable.

## Conventions
- Follow the code around your change. The web UI's API answers errors as JSON
  `{"error": ...}` through the existing helpers (bad_request, err400, ApiError). Profile
  files change under their lock (ShareStore::update, profile.update_shares).
- Document what users see on the `docs/` page of its area, and add a page for a new area.
  `README.md` is the front page: change it only to add a new area's short entry and its link.
  GitHub cuts a README past 500 KiB on the repository page, and its links into the cut part go
  nowhere (#3205).
- To split a large file, move code only, and prove it with
  [split-move](https://github.com/mcbelton/proofkin/blob/main/skills/split-move.md).

## Web UI rules
`docs/ux-guidelines.md` has them, and `tests/ui.rs` enforces several:
- Build the DOM with el(...) and textContent. Never use innerHTML, outerHTML,
  insertAdjacentHTML or document.write, and never window.confirm (use confirmDialog).
- Every dialog in `ui/index.html` is guarded with guardDialog, and closes with Escape and
  Cancel.
- No style attributes (the page's Content-Security-Policy blocks them): use classes in
  `ui/app.css`.
- Show times only through stamp(...).
- Forms: labels above fields, hints below them in .muted.small, and one primary button on
  the right with Cancel to its left. Errors show inline, in a .form-error element with
  role="alert", in the server's words, and keep what was typed. While a request runs, its
  button is disabled and says so ("Saving…").
- Plain words: say what a control does.

## Release gates
Code that works only with peers on a newer release checks the peer's version first, so an
older peer isn't asked for what it doesn't know. The gates so far:
- `changed_tests::SINCE`: the `changed` check;
- `pulls::COPILOT_ASK_SINCE`: asking Copilot to review a pull request;
- `telemetry::RESOURCES_SINCE`: agents that report their machine's resources.

A new gate names the release that will ship it. The release then gets at least that version
([release-batch](https://github.com/mcbelton/proofkin/blob/main/skills/release-batch.md)).

## Report
End with the files you changed, the tests you added and what each proves, and anything left
to do.

## Lessons

- Changing pull request or batch merge `gh` calls, round counting or 'waiting for a person' wording (`src/pulls.rs`, `src/agent/pull_requests.rs`): update fake `tests/fixtures/pull_review_gh.cjs` and run affected `tests/pull_reviews.rs` tests by name; they time out, not fail. (evidence: #1719 check-1 29d8642942b0, #2579 ci-1 b58a8fb5a9f6)
- In `src/tracker`, if reading existing GitHub issues fails (None or unknown), create nothing on any path, including start and continuation; a fallback create duplicates issues GitHub already made. (evidence: #1801 review-1 f18c35e2f28c)
- When a background task writes a new profile-store field (e.g. `remember_os` via `spawn_blocking`), make `tests/agents.rs` tests compare only the fields they test, not the whole store with `assert_eq`, or they flake. (evidence: #1812 review-1 e91691c3f7f5)
- Web UI CSS or script changes (`ui/app.css`, `ui/app/`) must pass the 'ux' check, which opens each screen at several widths, including 1024 px, in light and dark themes. (evidence: #1837 ci-1 27d436d4263c)
- New API requests a screen sends on open must succeed against the seeded e2e agent or handle a missing feature quietly; their error toast fails the 'ux' check (e.g. axe dark-theme contrast). Fix the request, not the toast colors. (evidence: #1837 review-1 608e0020d21d)
- When renaming a UI label, search the whole crate for the old name, including CLI hints in `src/start.rs` and `src/main/` and shared-constant text (feed, audit, 'cancelled by'). Keep saved data values, like a task's via "Develop", unchanged; change only displayed text. (evidence: #1876 review-1 fe221eeb4e16)
- When changing Proofkin's `az` calls for Azure Repos, update the fake in `tests/fixtures/azure_repos_az.cjs` to answer them, keep its `state.lock` around every call, and run `tests/azure_repos.rs` tests by name. (evidence: #1895 ci-1 4a99f0995c5a)
- When changing machine group hours charts, cost checks, capacity proposal or upgrade notes, update and run `node tests/machine-charts.test.cjs` and `node tests/capacity-proposal.test.cjs`; `ui::` Rust tests run them in CI. (evidence: #1907 ci-1 e1b9a5acf690)
- To stop changes to protected paths like `.proofkin/**` (e.g. `src/ui/develop/never.rs`), check the files the PR or step actually changes, not the plan, review or resume text for the literal path. (evidence: #1913 review-1 2bfd2e417e07)
- When ordering a peer's shared queue (`order_queue` in `src/agent/slots.rs`), apply a requester's priority only among their own tasks; other bosses' tasks keep arrival order unless the owner sets `proofkin agent limits --honor-priority all`. (evidence: #1912 review-1 c28f36702b3b)
- Treat peer-reported names or text (hello, DisplayName) as untrusted before putting them in a PR, issue or comment under the owner's account; neutralize mentions, links and markdown, e.g. as inline code. (evidence: #1990 review-1 2bdcf4500857)
- When `src/plan/running.rs` reroutes a waiting step (e.g. to #any after a grace period), keep steps pinned to a non-allowlisted name failing with 'not connected'. Run `agents::plan_steps_after_a_failure_are_skipped` by name. (evidence: #2023 review-2 1b226d775329)
- If `src/plan/step_clock.rs` pauses a step's timeout in a state like merging, add a separate limit for that state; the conflict-resolve loop and Claude/Codex runs have no limit of their own. (evidence: #2023 review-1 9e6d9e8fc2c9)
- In `src/presence.rs`, count only time this agent was running as watched when learning usual absences; outages spanning a restart (e.g. `--upgrade`) are otherwise counted as present. (evidence: #2023 review-1 9e6d9e8fc2c9)
- A web UI button's aria-label must include all its visible text (badges, counts like 'N chars'), or drop it; otherwise axe `label-content-name-mismatch` fails the 'ux' check. (evidence: #2083 review-1 b9776810c182)
- When seeding new e2e agent data in `e2e/agent/start.mjs` (e.g. a knowledge topic), check the UI it newly makes pages draw, like the Knowledge list in `ui/app/50-health.js`. (evidence: #2083 review-1 b9776810c182)
- In `ui/app`, time-limit only requests a button waits on (see `limitedFetch`), not every `api()` call; page loads like `/api/state` and `/api/ops` can exceed 15 s on a busy agent. (evidence: #2090 review-1 8469fa5b5f27)
- When changing what a step's timeout covers in `src/plan/step_clock.rs`, update `absences::expected_ms` in `src/plan/absences.rs` to cap only that time, or placement may pick a member about to be absent. (evidence: #2088 review-1 e4c1cb9af67d)
- When the stand-in saves a new file on the owner's machine (e.g. under `standin/`), list what it keeps and for how long in `docs/stand-in.md`'s 'Kept, on the owner's machine only' table, and fix 'Not kept' if needed. (evidence: #2174 review-2 f800b62d2ff7)
- Cap background model runs (e.g. stand-in eval reruns in `src/standin/going_live.rs`) by case count and frequency; rerun a topic changed by Proofkin's own writes only once it stops changing. (evidence: #2174 review-1 13e7c9abed97)
- When an owner's OK in `src/repo_connect.rs` commits what they were shown (e.g. CI YAML), send it or its hash with the confirm, commit exactly that, and refuse if the derived content or branch file changed. (evidence: #2173 review-1 030b5e332de2)
- Keep chat memory upkeep cost bounded: periodic rebuilds in `src/chats/memory/update.rs` must not reread every turn from the start, or prompts and judge calls grow quadratically. (evidence: #2198 review-1 a47a445426e2)
- Background stand-in jobs reading Work IQ (e.g. learning) must leave part of the shared `Purpose::StandIn` daily budget for the live stand-in and stop before using it. (evidence: #2186 review-1 005ded2129d4)
- If a repository folder has its own GitHub account (e.g. in `repo-accounts.json`), use it for every operation on the folder, not just the clone. (evidence: #2206 review-1 6d72f34c6b47)
- When an `src/agent/` quota skips counting later tasks from another person's boss (e.g. later PR rounds), verify them against what this peer recorded, like the branch or PR the first task opened, not requester-sent labels. (evidence: #2231 review-1 85cbf2a80266)
- When `src/plan/` placement starts skipping members for a reported limit (e.g. hourly quota), keep tests in `tests/ui.rs`/`tests/agents.rs` that need a refusal by using an unforeseeable one like a usage cap; test the skip separately. (evidence: #2231 review-2 10df7a92980a)
- In `src/tracker/guard.rs`, fail closed when a step's repositories are unknown (empty `work_repositories`, e.g. holders offline): at plan check, start and resume, block or defer tracker writes. (evidence: #2233 review-1 1fb2f4d6a3e4)
- Route every run's tracker write, including UI actions like `src/ui/checks.rs` perf fixes, through the tracker guard for that run's repository; check `tracker::open_for` callers. The default tracker may be public while the repo is private. (evidence: #2233 review-2 4f76614b586e)
- When `src/agent/connections.rs` limits a step's drops or time away, reset the count once the member is back, holds the step and stays connected a while, or brief sleeps hours apart fail and rerun long steps. (evidence: #2301 review-1 ce6641e49f2d)
- When moving a profile's folders (`src/work_dir.rs`), also update its digital workers' share paths, which copy the owner's (`src/workers.rs`). (evidence: #2399 review-1 7084370be751)
- Don't round-trip Windows registry values like PATH through `reg.exe` output and `reg add`; it prints in the console code page and breaks non-ASCII. Use a Unicode-safe API. (evidence: #2399 review-1 7084370be751)
- Code finding the Windows host's Proofkin home from WSL (`src/machine_link.rs`) must honor this process's `PROOFKIN_HOME`, or tests write into the developer's real home. (evidence: #2399 review-1 7084370be751)
- Measure run segments compared with awake-time limits (`src/run_ledger.rs`, `src/run_bottlenecks.rs`) with `crate::awake` time, not `SystemTime`, so machine sleep isn't booked as wait or model time. (evidence: #2407 review-1 0df675388bb9)
- When a claim in `evidence/claims/` or a `docs/` page says which item code picks (e.g. a step's final member), make the code match and test a case where picks differ, or reword the claim. (evidence: #2407 review-1 0df675388bb9)
- In `src/plan/waits.rs`, keep skipping paths named only as comparisons ('as X already does', allowing words like 'already'/'also' and plural 'do' between); after changing which step-text paths count as overlap, run `cargo test --locked --lib plan::waits`. (evidence: #2440 check-1 47bcbc7d34ae, #2542 review-1 70dae533a894)
- When a develop session takes a hold (e.g. merge hold in `src/ui/develop/holds.rs`), release it on end, cancel, timeout, delete and auto-archive in `routes.rs`; make `held()` in `src/develop.rs` count holds so it isn't archived. (evidence: #2436 review-1 17cbe1ca6e31)
- Keep a per-session abort handle for detached `tokio::spawn` tasks a develop session starts (e.g. plan drafts in `src/ui/develop/drafts.rs`) and abort them on delete, or they keep using the model and work guard. (evidence: #2436 review-1 17cbe1ca6e31)
- Before an event becomes the only way content reaches a model, check its size limit (`Event::new` cuts at `MAX_DRAFTED_CHARS`); put content first or give a tool to read it whole. (evidence: #2436 review-1 17cbe1ca6e31)
- When `src/llm/policy.rs` or `commandRefusal` in `bridge/index.mjs` refuses commands reaching home profiles, check the whole command: cd then relative paths, `%HOMEPATH%`, `GetFolderPath`, `~` and wildcards evade word checks. Change both alike. (evidence: #2441 review-1 96342d01d49b)
- When `src/agent/tasks.rs` refuses step changes to protected files like `.proofkin/*.md`, name them and let the model retry while attempts remain, as the conflict-markers check does; don't fail the task. (evidence: #2441 review-1 96342d01d49b)
- When refusing commands naming `.proofkin`, still allow reads of committed files via a Git revision (`git show HEAD:.proofkin/x.md`, `origin/main:`, `:path`); review steps need them. (evidence: #2441 review-1 96342d01d49b)
- In `src/plan/fan_in.rs`, skip a step's patch as already covered only if it was built on the shared earlier step's current version; after a sign-off redo, finished parallel steps keep old work. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When `src/worktree.rs` merges step patches with `git apply --3way`, pass deletions, renames and paths missing from the index to the model as conflicts instead of failing via `?` in `src/agent/tasks.rs`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When a step field like `apply=` can hold a list, make every UI editor (e.g. Start from in `ui/plan-builder.js`, `setApply` in `ui/plan-designer.js`) edit the whole list or be read-only. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When adding or changing a built-in inbox handler (`src/inbox/actions/builtin.rs`), update the exact handler/triage-kind lists in `src/inbox/actions/tests/assigned_work.rs` and run them by name. (evidence: #2453 ci-1 1958a16c8d83)
- Redact all model output an inbox action posts or saves, including nested fields like a proposal's `at` thread texts; struct-update copies (`..proposal`) pass unredacted fields to posts and `runs.json`. (evidence: #2453 review-1 d32f0b5c6296)
- Count a model call before making it, including failed or unparseable runs, toward daily caps like `max_reviews_per_day`, or a bad input triggers uncapped calls on every look. (evidence: #2453 review-1 d32f0b5c6296)
- In `src/inbox/actions`, treat model text derived from untrusted issues or messages (e.g. a proposal's goal) as untrusted; pass it as data like `ItemText`, never as the owner's instructions. (evidence: #2450 review-1 be7cf65b7cd8)
- In `src/inbox/actions/engine.rs`, when one request's GitHub read fails (e.g. 404/410), record a failed run and continue, or that request blocks the handler's others on every retry. (evidence: #2450 review-1 be7cf65b7cd8)
- For issues in a separate tracker repository, read policy such as plan from the work repository; if several share the tracker, use the one triage named among them, else skip the issue as ambiguous. (evidence: #2450 review-1 be7cf65b7cd8)
- When a saved run record gains a field with an old-record fallback, save empty as distinct from missing (`Some(empty)` vs `None`), or empty new records take the old path and released holds return on resume. (evidence: #2485 review-1 ac813387b61d)
- Don't find a run's merge or step holds by the audit record's run field; only `merge=hold` sets it. Use the record's step and PR, or save holds with the run. (evidence: #2485 review-1 ac813387b61d)
- Test state that must survive resume end to end: create it via API or UI, end, resume, check; also release then resume, and chained resumes. Hand-set saved fields pass even if the save is removed. (evidence: #2485 review-1 ac813387b61d)
- In `bridge/index.mjs`, fail a Codex turn only on `turn.failed`; Codex also emits 'error' for streams it retries itself (e.g. 'Reconnecting... 1/5'). (evidence: #2537 review-1 f9d18e7c0fa3)
- In `src/llm/timing.rs`, close an attempt's open Copilot tool calls when its run returns, not at `finish()`; end events go missing after aborts, session errors or lagged subscriptions. (evidence: #2537 review-1 f9d18e7c0fa3)
- When timing holds retries or rate-limit waits until a later successful call, make `finish()` keep pending retries, waits and open rate-limit starts even with no turns, like the bridge's `closeTurn()`, or 429 failures lose provider time. (evidence: #2537 review-1 f9d18e7c0fa3)
- When changing `ui/app/` scripts, update and run whole-app node tests (e.g. `tests/develop.test.cjs`, `early_events.test.cjs`, `stream_delay.test.cjs`, `ui_reconnect.test.cjs`) and `cargo test --locked --test ui a_sliced_app_js_function_calls_helpers_from_outside_its_slice`. (evidence: #2538 ci-1 50262277e23e, #3434 ci-1 5ced16fdb84c)
- When writing a struct literal or adding a struct field (e.g. `plan::controls::Pause`, `plan::StepState`), set every current field and update every literal in `src/` and `tests/*.rs` (e.g. `src/resume.rs`, `tests/pull_reviews.rs`); run `cargo clippy --all-targets` to catch E0063. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73, #2544 check-1 60e628de26be)
- To detect a changes-requested review, don't rely only on `reviewDecision` (null without required reviews); also read each reviewer's latest review state. (evidence: #2538 review-1 6776d6971993)
- When guarding work-repo content from personal or unknown machines, enforce it on every send path: mark and carry outputs from work folders (like `sent_labels`) to check sign-offs and later steps, and filter PR reviewers and approvers. (evidence: #2452 review-1 7d9d072d32be)
- Clone only through paths that run `check_clone`, including repo connect's reading copy; `link_url_unchecked` skips it. (evidence: #2452 review-1 7d9d072d32be)
- Fail work and managed checks closed: treat token-connected repositories as possibly work, and don't count a machine as managed just for reporting `MdmUrl` or `WorkplaceMdmUrl`. (evidence: #2452 review-1 7d9d072d32be)
- When reading replies from an outside MCP server (e.g. `@microsoft/devbox-mcp` in `src/devbox_wake.rs`), check the pinned package's real fields (a start's ID is in `name`, not `operationId`) and make fakes match. (evidence: #2541 review-1 1d04416e754f)
- When adding a side effect (e.g. waking a Dev Box) to shared placement like `pick_peer` in `src/plan/routing.rs`, make it opt-in for `squad_choice_with` callers so read-only checks (`src/ui/images.rs`, `src/ui/plan_images.rs`, `src/ui/tasks.rs`) never start a machine. (evidence: #2541 review-1 1d04416e754f)
- When changing how `ui/` wires the image-view dialog or its `guardDialog` call, update the regex in `tests/message_images.test.cjs` and run `ui::message_boxes_attach_images_and_show_the_images_sent_full_size` by name. (evidence: #2542 ci-1 7c743954755c)
- In `src/fix_main.rs` and `src/fix_main/revert.rs`, retry one-off GitHub read errors after drafting (e.g. a 502) or wait the normal TICK keeping the draft; don't call `failed()` with its 30-minute `RETRY_MS` block. (evidence: #2542 review-1 70dae533a894)
- When stopping or replacing a command like `gh webhook forward` (`src/inbox/actions/follows/listen.rs`), kill the whole process tree (process group or job object; `kill_on_drop` kills only gh) and start a new forward only after the old tree exits, or it hits 'Hook already exists'. (evidence: #2539 review-1 3161de3ddf26, #2801 review-1 c29d02ab2569)
- Keep the external_content escape copies, `CLOSING` in `bridge/index.mjs` and `CLOSING_TAG` in `src/boundary.rs`, matching; both must escape closing tags with no final '>' (e.g. `<\/external_content` at line end). Test partial forms too. (evidence: #2539 review-1 3161de3ddf26, #2791 review-1 81fad43f40b5)
- In `src/plan_draft.rs`, add text to a drafted plan before the check-and-retry loop, or recheck after; match lines as the parser does (trimmed, length limits). (evidence: #2539 review-1 3161de3ddf26)
- Don't add a `CHANGELOG.md`; describe user-visible changes on the matching `docs/` page (`README.md` only for new areas). Release notes come from merged PRs. (evidence: #2546 review-1 fa68ed858fb2)
- When `src/tracker` feeds issue comments to tasks, query `isMinimized` and `minimizedReason` and drop comments maintainers hid (spam, abuse, outdated). (evidence: #2546 review-1 fa68ed858fb2)
- Read Worktree warnings like `cache_warnings()` in every caller, including `Worktree::for_pull_request` rounds (`src/agent/pull_rounds.rs`, `pull_requests.rs`, `src/pulls/ci.rs`), not only `src/agent/tasks.rs`. (evidence: #2546 review-1 fa68ed858fb2)
- When adding a nested element like another summary inside a UI box in `ui/app/` (e.g. `.skills-box` in `ui/app/30-squads.js`), make locators on that box and tag in `e2e/ux/pages.mjs` and `e2e/tests/` match one element. (evidence: #2581 ci-1 d99f310796d7)
- When an e2e UX fixture adds data like a squad to `/api/state`, also seed it in `e2e/agent/start.mjs`; the live peers SSE event replaces `state.squads`. (evidence: #2604 review-1 64c39efefda5)
- When changing `e2e/ux/rules.mjs` or a rule's message, update matching expectations in `e2e/tests/self-test.spec.mjs` and `e2e/tests/dialog-contract.spec.mjs`. (evidence: #2604 ci-1 1f1a1cfa0106)
- When changing dialog names, focus or announcements in `ui/` scripts (e.g. `ui/idea.js`, `ui/plan-family.js`), update and run `node tests/standin_setup.test.cjs`; a `ui::` Rust test runs it in CI. (evidence: #2604 ci-2 a05f2d289bf5)
- When adding or changing a parser-accepted plan header option or step kind or its description, update `ui/plan-text.js` with one short line each and run `cargo test --locked --lib plan::parsing::the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes`. (evidence: #2616 ci-1 6abf5d924db9)
- A PR that closes an issue must meet all its acceptance criteria, even if a review asks less; e.g. a drafter check must also run in `src/plan/conventions.rs` with tests for each named exception. (evidence: #2616 review-1 23f7c80f64c6)
- In `src/inbox/actions` and `src/ui/inbox.rs`, never treat a failed read of handlers, allowlist, squads or catalog as empty: keep loaded data and show a redacted section error. A POST accepting fallback choices (e.g. act/fyi/none) must not require the failed read. (evidence: #2696 review-1 aec288e16fc5, #2696 review-2 1b89f789b0d9)
- For inbox sign-offs, base Retry on the recorded proposal state and digest, since HTTP success can record a failed state; test failed Approve. Never retry completed, partial, uncertain or changed actions; explain and offer a safe next step. (evidence: #2696 review-1 aec288e16fc5)
- Publish every lock-like file in fake tools (e.g. `e2e/agent/gh.cjs`), including stale-lock breakers, atomically with its owner via temp file then link/rename; check ownership before unlinking. Test with publishers delayed between steps so two waiters can't both proceed. (evidence: #2707 review-1 356f8d4b41a6, #2707 review-2 fcb622f8a918)
- When an inbox source (e.g. `src/inbox/sources/azure.rs`) detects new assignments, read each changed item's revision history to catch owner -> other -> owner; test that and an ordinary edit. (evidence: #2703 review-1 e73e5f57cdea)
- In `src/inbox/actions/rule_of_two.rs`, count a Plan action as able to change external state unless its plan is enforced internal-only; plans can write trackers or ship PRs. (evidence: #2703 review-2 dd92e8e684db)
- Run repository-controlled tools (e.g. hooks in `src/hooks_check.rs`) only on a runner blocking network and writes outside scratch; if unenforceable, report and don't start. Detection-only work may run. (evidence: #2705 review-1 fd85f0696796)
- When putting changed paths in a tool's argv (e.g. pre-commit in `src/hooks_check.rs`), reject or rewrite option-like paths (starting with '-'); test with a harmless one. (evidence: #2705 review-2 0c31e556a1e7)
- When a scanner or review finds a security gap, fix the runtime code; don't weaken docs or evidence claims. (evidence: #2705 review-2 0c31e556a1e7)
- When `src/fix_main` gathers CI artifacts (e.g. ux-report), prefer a small uploaded failure summary artifact; full archives near 300 MB exceed the 100 MiB cap. Bound downloads and test an over-cap report. (evidence: #2708 review-1 bd533a0eaf85)
- UI POSTs that start work (e.g. Develop Send) must send a stable idempotency key per pending attempt, new when input changes, so a retry after a lost reply can't start a second turn or session. (evidence: #2737 review-1 362786a3703e)
- Pass `irreversible: true` to confirmDialogs that notify others or act on GitHub (ux rule 8). When one becomes Cancel-first, change `#confirm-ok` focus checks in `tests/*.cjs` (e.g. `tests/factory-accessibility.cjs`) to `#confirm-cancel`; run their `ui::` tests by name. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391, #2836 review-2 232705742d78)
- When untrusted markdown in `ui/markdown.js` shows link hosts, cover every link path, including `mdRefs` issue/PR refs from `chatRefs`, not only `mdLink`; test both refs and leave trusted rendering unchanged. (evidence: #2738 review-1 cf46291ca185)
- When changing what `ui/markdown.js` renders, update node tests that check rendered text (e.g. `/^Back: /` in `tests/inbox_back.test.cjs`) and run their `ui::` Rust tests by name. (evidence: #2738 ci-1 19581bbaee29)
- In `src/plan_draft/decisions.rs`, don't flag a `// decision:` line the owner's redraft note changed as a dropped error (or offer a working accept); `planDraftProblems` in `ui/app/45-playbooks.js` blocks Run plan on it. (evidence: #2789 review-1 b4fdc432aa50)
- In `src/outbound.rs`, apply each Markdown link/image rule to matching raw HTML: add ' (host)' after an `<a href>` whose text isn't its address, treat `<image>` as `<img>`, and test inline and HTML-block forms. (evidence: #2791 review-1 81fad43f40b5)
- Filter outbound text as each host renders it: strip blockquote '>' markers before reading HTML tags from a source range, and treat Azure Repos' `![alt](url =WxH)` as an image even with empty alt. (evidence: #2791 review-1 81fad43f40b5)
- When changing `ui/standin.js`, update `tests/standin.test.cjs` and run the `tests/ui.rs` wrappers for each affected section (`answer`, `messages`, `reading`, `compose`); the Node script needs a section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- In stand-in UI handlers that await a request (Done, Send in `ui/standin.js`), change selection and focus only if the acted-on entry is still selected. (evidence: #2794 review-1 3540996ab28c)
- When merging a returned stand-in entry into the cache, clear omitted optional `Entry` fields like `mark` but keep absent queue-only fields like `no_draft`, as `standinLogReplace` in `ui/standin.js` does. (evidence: #2794 review-1 3540996ab28c)
- In `src/workiq/stdio.rs`, use one deadline for setup, handshake, write and response. Write timeout kills the CLI; response timeout drops only its waiter (`stop_if_hung` stops only if none wait). Cancel queued writes without partial lines; await exit after kill. (evidence: #2793 review-1 01c95ca9e12d)
- When sanitizing a list from a newer peer (e.g. tool-progress sources in `src/tool_progress.rs`), clear the whole list if any value is unknown (`Other`) so summaries fall back to generic text. (evidence: #2793 review-1 01c95ca9e12d)
- When changing peer tool-progress summaries (`src/tool_progress.rs`, `ui/app/20-chats.js`), update `tests/chat_workiq.test.cjs` and `tests/ui.rs`, then run `ui::a_peers_tool_summary_shows_live_in_the_asking_chat_and_goes_with_its_turn`. (evidence: #2793 ci-1 9a1947745f48)
- When a `docs/` page like `docs/trust.md` summarizes a rule from several issues or PRs, cite every source the issue names (e.g. #2668 and #2709) next to the heading. (evidence: #2800 review-1 45f77986a7ba)
- In `src/github_events.rs`, match deliveries naming PR numbers only by number; use head/branch fallback only for unnumbered ones (e.g. CI), or PRs sharing a head all wake. (evidence: #2801 review-1 c29d02ab2569)
- When a polling worker moves to event wakes with a longer interval, keep the first read at the short `pulls.poll()` interval and add a wake with cache invalidation for each input (e.g. merge rules); late subscribers get no connect wake. (evidence: #2801 review-1 c29d02ab2569)
- Give `windows.yml` jobs a merge waits on the same condition for pushes to `proofkin/queue/**` as for PRs; keep the `windows` call in `ci.yml` PR-only, or runs cancel each other. (evidence: #2811 review-1 860430128066)
- When choosing a peer for an `LlmTask` (e.g. lessons repair), admit only peers whose capabilities include its provider; `send_task_with` in `src/agent/delegation.rs` refuses others, and a saved worker preference keeps repicking them. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- For delegated tasks that must survive restarts, reserve and save the task ID before sending, and on recovery resend the identical request; `begin_serving` replays cached results only on a full match. (evidence: #2837 review-1 d9654542a84a)
- To tell processes apart across snapshots (`src/agent/workspace.rs`, `tests/agents.rs`), compare PID, start time and, on Windows, parent (`identity()`); Windows reuses PIDs at once. (evidence: #2837 ci-1 61e148cd4f79)
- Order equal-ranked items in multi-repository tracker lists (`ui/app/60-workiq.js`, `ui/plan-tree.js`, `src/tracker/suggest.rs`) by creation time before issue number, including nested sub-issue rows. (evidence: #2836 review-1 59a9f9ebbc5c)
- When `ui/app/` parses or prefills values the server checks (squad, peer, squad:folder targets), use the server's exact pattern and length limits. (evidence: #2836 review-1 59a9f9ebbc5c)
- When a step returns from failed or skipped to Waiting (e.g. `apply_state`), clear terminal fields like `finished_ms` and `output`, or Pause, Move and the UI still treat it as ended. (evidence: #3350 review-1 2ad1403ff463)
- For APIs asking a plan runner to act (e.g. retry-now in `src/ui/queued_resume.rs`), reply success only after the runner rechecks and saves; close requests atomically when scheduling ends; a checkpoint with no runner gets 409 with a reason. (evidence: #3350 review-1 2ad1403ff463)
- In `ui/app/` POST reply handlers, change only the state the request acted on; if a rerender removes the focused button, focus its card (`tabindex="-1"`). (evidence: #3350 review-1 2ad1403ff463)
- When `src/ui/compress.rs` compresses a response with a strong ETag (e.g. the agent card from `src/ui/connect.rs`), make it weak or per-encoding, update conditional matching, and keep `Vary: Accept-Encoding` on 304s. (evidence: #3349 review-1 0c2a932ba449)
- In `e2e/tests/self-test.spec.mjs` fixture pages, add `defer` to head scripts that use `document.body`, or they throw and fail the UX workflow. (evidence: #3349 review-1 0c2a932ba449)
- When changing how the inbox page's scripts load or run, update `tests/inbox-page.test.cjs` and run `ui::the_inbox_setup_controls_work_on_the_whole_page_with_its_scripts_in_order` by name. (evidence: #3349 ci-1 a071c35888db)
- Before hooks run in `src/hook_setup.rs`, restore every base file they can reach: wrapper scripts, `VAR=1 sh x.sh` prefixes, all lefthook formats (TOML, JSON, JSONC) and globbed `extends` on the base tree. Fail closed on unresolved dependencies. (evidence: #3352 review-1 8bddd477da3a)
- After repository hooks run (`src/hooks_check.rs`), don't run host Git on the scratch repo, which hooks can poison; run it in the sandbox or rebuild trusted metadata, and keep the empty hooks directory read-only. (evidence: #3352 review-1 8bddd477da3a)
- Tests putting a stand-in tool (e.g. fake `lefthook`) on PATH must prepend its directory, not replace PATH; Unix scripts still need tools like `cat`. (evidence: #3352 review-1 8bddd477da3a)
- In `e2e/perf/measure.mjs`, report a timing as unavailable, not zero, when a trace lacks renderer metadata or known task slices, and keep it so through aggregation so `judge()` applies each budget's mode. (evidence: #3361 review-1 db8169ee48c1)
- Before an `e2e/perf` test measures a load, make sure the page opens the intended seeded data and assert its ID and size; other seeds (e.g. `startAgent()` sessions) can become the default. (evidence: #3361 review-1 db8169ee48c1)
- In `e2e/perf/measure.mjs`, name the heaviest call stack by its full path, uncapped, in the report and missed-budget details, so the final render function (e.g. `renderTasks`) shows. (evidence: #3361 review-1 db8169ee48c1)
- Have web UI APIs like `/api/ops` read run counts or summaries from the in-memory index in `src/runs/index.rs`, not `RunRecord::list`, which parses every `run.json` on each refresh. (evidence: #3356 review-1 d7903fee746c)
- When an API (e.g. `/api/ops`, `/api/start`) moves to background-refreshed cached state, keep every field in its first answer with defaults and `state_at_ms: null`, and time-limit refresh waits, returning the current snapshot. (evidence: #3356 review-2 9286cd4dd281)
- In `tests/ui.rs`, don't prove an API answers at once with a tight wall-clock limit (`/api/github` once took 193 ms); use a generous limit or check saved state returns before the refresh finishes. (evidence: #3356 check-1 c0b82ae0cc09)
- In `src/fix_main.rs`, give a timeout-only `GithubFailure` verdict only after checking each attempt's job outcomes and time-limit annotations; no failing tests doesn't rule out other failures, and a human cancel isn't a timeout. (evidence: #3360 review-1 fc845c56d629)
- In `scripts/ci_cancelled.py`, read all annotation pages and treat a log as missing only on `BlobNotFound`, HTTP 404 or 410, raising others. In `windows.yml` and `ux.yml`, judge cancellation per job, since `always()` aggregates fail on cancelled parts. (evidence: #3360 review-1 fc845c56d629)
- Unit tests in `src/fix_main.rs` that match repository file text (e.g. `scripts/ci_cancelled.py`) must normalize line endings or match single lines to pass on Windows checkouts. (evidence: #3360 ci-1 73adc8e7faae)
- When scoping checks by changed paths (`src/check_scope.rs`), use `git diff --name-only --no-renames`; rename detection lists only new paths, hiding deleted Rust files. (evidence: #3354 review-1 62e62058bc2d)
- When changing plan editor step options in `ui/plan-text.js` or `ui/plan-suggest.js`, update `tests/plan_suggest.test.cjs` and run `ui::ctrl_space_opens_the_plan_suggestions_at_the_caret` by name. (evidence: #3354 ci-1 d0386701765c)
- In scrolling flex columns like `.chat-list` in `ui/app.css`, give items with an explicit `min-height` also `flex: none` or `flex-shrink: 0`, or they shrink below their text and fail 'ux'. (evidence: #3355 review-2 fc2f2243cf6e)
- In `src/inbox/actions`, treat a removed or missing handler as not live and refuse to sign off or send its drafts, so practice drafts can't become live sends. (evidence: #3355 review-1 be4d7ad99e1f)
- When changing when or how inbox sign-offs are refused, update `tests/inbox.rs` API tests that sign off drafts (e.g. `the_owner_grades_practice_drafts_and_answers_sign_offs_through_the_inbox_api`) and run them by name; they compare replies exactly. (evidence: #3355 ci-2 0f263b1cb808)
- In `src/plan/owner_merge.rs`, tie protected-file approval to a hash of the whole change (the patch, or the PR's `head`, `base` and `base_commit` without a patch), not the resulting file. (evidence: #3353 review-1 178b103a9f5c)
- In `src/ui/` owner checks, reload the profile and use its current GitHub account, not the startup copy; the owner can switch accounts while running. (evidence: #3353 review-1 178b103a9f5c)
- When changing `tests/app-loader.cjs` (e.g. pulling top-level `const` from `ui/app/`, name collisions), add focused `tests/app-loader.test.cjs` cases via bare `loadApp({})`, including a test-owned redeclaration. (evidence: #3426 review-1 bf4e32f14c1d)
- Compile a Linux-only test claimed as `os: unix` under `#[cfg(unix)]` and skip it at runtime off Linux; `scripts/evidence.py` expects `os: unix` tests on every non-Windows run, including macOS. (evidence: #3428 review-1 ce1b05c6eb3e)
- When the hooks sandbox (`src/hooks_check.rs`) hides daemon sockets, also hide each socket's resolved target folder, covering Nix, Guix and Docker Desktop WSL sockets. (evidence: #3428 review-1 ce1b05c6eb3e)
- If a sandbox test can skip itself (no Bubblewrap, writable runtime folder or listener), provide those in `.github/workflows/ci.yml` so it runs fully in CI; allow skips only locally. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/llm/policy.rs`, canonicalize a program's full original path before checking its parent against grants; never strip `..` textually, or `bin/link/../tool` matches a granted `bin/tool`. (evidence: #3429 review-1 689c24c358c9)
- When `src/llm/policy.rs` grants a resolved home folder (e.g. Rustup or Cargo), canonicalize the whole path, since `symlink_metadata` checks only the last component; do the same in doctor checks. (evidence: #3429 review-1 689c24c358c9)
- When `check_command` in `src/llm/policy.rs` splits a command into words, keep quoted arguments whole; test running a granted binary by full path from a home path with spaces. (evidence: #3429 review-1 689c24c358c9)
- In `src/plan/merges.rs`, after any await before a merge (e.g. paginated review-thread reads), recheck `has_turn`, `unless_stopped` and `may_merge` right before merging. (evidence: #3427 review-1 e0b09b173dad)
- Treat a GitHub comment with a hidden marker like `<!-- proofkin-review-reply -->` as Proofkin's only if its author can write to the repo (`Author::counts`, `collaborator_can_write`); anyone can post the marker publicly. (evidence: #3427 review-2 44d1feeef2b2)
- Recheck merge holds that depend on GitHub state (e.g. a reopened thread) periodically, even at the same head; if a write like `unresolve_thread` fails, keep a retryable hold, not one claiming success. (evidence: #3427 review-1 e0b09b173dad)
- In `src/agent/pull_rounds.rs`, when a review round defers check timeouts, apply it on every rerun path (`merge_base_before_push` into `check_clean_merge`, the built-in `deps` early return); keep CI-fix rounds strict and report the warning. (evidence: #3431 review-1 63d9b5655176)
- Before treating a test check timeout as a warning, keep and parse its partial output (`run_check_command` drops it on timeout), so an earlier failing test in the same Cargo run still fails the round; test it. (evidence: #3431 review-1 63d9b5655176)
- In `src/evidence.rs` tests waiting for a spawned background process (e.g. `a_cancelled_check_ends_even_a_process_whose_parent_already_ended`), allow a generous start-up wait for busy Windows workers. (evidence: #3431 check-1 4bdcb151384a)
- When a factory operation deletes or moves an agent, such as trash in `src/factory/store.rs`, run it under the same per-agent lock as release and draft writes. (evidence: #3430 review-1 d893c2f01b22)
- When an API handler accepts a new request shape (e.g. lifecycle without `reason`), update `docs/agent-factory/spec/openapi.json`, including `required`, so validating clients accept it. (evidence: #3430 review-1 d893c2f01b22)
- Start background housekeeping (e.g. purging factory trash) from the owner's normal startup, not only `ui::start` in `src/main/agent.rs`, since profiles can run without `--ui`; signal deletions to pages with a lasting change signal. (evidence: #3430 review-1 d893c2f01b22)
- In `src/tracker/api.rs`, treat an empty or whitespace `gh` success body as unreadable invalid JSON, not a CLI failure, so merge rules retry; test empty and truncated replies. (evidence: #3433 review-1 1bc22d4cf129)
- In `src/plan/merges.rs`, when unreadable-GitHub retries run out for a queued PR, report a GitHub wait and keep its queue place; don't let the error reach a handler reporting `Waiting::Person`. (evidence: #3433 review-1 1bc22d4cf129)
- When a PR file check depends on its base (`src/github/pull_requests.rs`), pin head, base branch and base commit around the `/pulls/{number}/files` read and compare `baseRefChanges`; the compare API caps at 300 files. (evidence: #3432 review-1 39f7ec033e28)
- When deduplicating owner merge approvals (e.g. `Paused::approve_owner_merge` in `src/plan/controls.rs`), compare head, base branch, base commit and hash, so a newer confirmation replaces a stale one. (evidence: #3432 review-1 39f7ec033e28)
- After changing merge queue or owner-merge handling in `src/plan/merges.rs`, run `cargo test --locked --test pull_reviews a_pull_request_its_owner_merged_while_the_boss_checks_it_leaves_no_note`. (evidence: #3432 ci-1 a7bd359b7000)
- For versioned UI reads (`ui/app/10-core.js`, `src/ui/versioned.rs`), apply only responses newer than the cache and deltas whose `since` equals it; keep server versions monotonic across restarts and retry failed event reads with bounded backoff. (evidence: #3434 review-1 7a7e5723e863)
- Before `docs/web-ui.md` says when a card reads data, check every automatic load path, including `ui/app/70-live.js` event handlers and `loadState`. (evidence: #3434 review-2 315ce5acc16d)
- When the UI combines run stores a finishing run moves between (checkpoints and saved-run index in `src/ui/runs.rs`), read checkpoints first or retry if the index version changes; test the handoff. (evidence: #3435 review-1 5aabb3212b6c)
- Before acting on failed PR checks, confirm CI started (`ci_started`) and no non-Proofkin check is running; `ci_state` says `FAILURE` mid-run, and empty or Proofkin-only rollups look settled. (evidence: #3494 review-1 7bb4055d86cb)
- When a timer starts per-repository background work (e.g. draft tends in `src/ui/repo_lessons.rs`), reserve the repository before spawning and release it at the end, so tasks don't pile up behind `TENDING`. (evidence: #3494 review-1 7bb4055d86cb)
- Before cancelling an active PR round to move its step, check the round kind can be handed over; only review and CI-fix rounds carry work (`carry_round`). (evidence: #3493 review-1 3d4883acb079)
- When a PR round holds a work slot without a model attempt (e.g. `update_pull_branch`), call `start_log` with the round name so `progress.log.round` (read by `PullSeen::saw`) names it. (evidence: #3493 review-1 3d4883acb079)
- If a restart-persisted attempt count (e.g. auto CI starts in `src/agent/ci_start.rs`) can't be recovered, don't treat it as zero; wait and retry recovery, letting only explicit owner requests proceed. (evidence: #3493 review-1 3d4883acb079)
- In `src/ui/pages.rs`, if a list cursor's anchor item is gone, restart from the start allowing repeats; don't guess position from other items. (evidence: #3492 review-1 756778752583)
- When an Inbox list in `ui/inbox.js` moves to paged or summary reads, send find and filter chips as server query parameters on every request and reset the cursor when they change. (evidence: #3504 review-2 275989d31253, #3504 review-3 3334f300d015)
- Before merging a next page into a cached list in `ui/inbox.js` or `ui/standin.js`, check its collection version and retry stale pages, or old pages overwrite newer rows or restore removed ones. (evidence: #3504 review-1 e8bf5560fe77)
- Don't use an inbox request's `revision` alone to judge cached details current; `record_triage`, `retriage_at` and `grade_with` change fields without raising it. (evidence: #3504 review-1 e8bf5560fe77)
- Don't set `CARGO_BUILD_JOBS: "1"` in `.github/workflows/ci.yml`; on the 4-core runner it serializes codegen and linking of 43 test binaries, making builds slower than the old full step. (evidence: #3525 review-1 d2f241d29084)
- When slimming `src/ui/live.rs` summaries like `StepCard`, keep fields plan views read (`failure`, `waits`, `model`, `effort`, `not_affected`) and a short `reason` for failed/cancelled tasks; don't restore `output` (views use `GET /api/tasks/{id}`). (evidence: #3524 review-1 54fae2bccb40, #3524 review-2 fee84d042670)
- When a UI list moves to paged reads, find consumers that treated loaded pages as the whole list (e.g. `stepRetryChoice` in `ui/app/25-first-steps.js`, `runStatsSaved` in `ui/app/30-squads.js`). (evidence: #3524 review-1 54fae2bccb40)
- When changing step cards (`src/ui/live.rs`, `ui/app/25-first-steps.js`, `ui/develop.js`), update `tests/step_activity.test.cjs` and `tests/develop.test.cjs` and run `ui::the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff`. (evidence: #3524 ci-1 335dbec7ed47)
- Reload once-per-visit Settings reads in `ui/app/` when inputs change (e.g. `inbox-repos` on `repo-accounts`), and recheck data like branch status on refresh timer or reconnect, not only on `/api/github` row changes. (evidence: #3544 review-1 c3dfecd04ac2)
- When a retried load overlays local saves on the server snapshot (`ui/app/35-plan-settings.js`), keep only saves made during the current attempt, or old saves overwrite other tabs' newer changes. (evidence: #3544 review-1 c3dfecd04ac2)
- When changing code near `github = answer;` and `renderDepsRepos()` in `ui/app/55-github.js`, update the regex in `tests/settings.test.cjs` and run `ui::the_merging_card_turns_taking_over_dependency_bot_pull_requests_on_per_repository`. (evidence: #3544 ci-1 c7e21b33735a)
- When changing what the first view loads (`/api/state`, other `/api/...` reads), update `tests/load-budget.test.cjs` and run `cargo test --locked --test ui the_first_view_keeps_its_load_budget` (both scales). (evidence: #3545 ci-2 53123d4c9b35)
- Before deleting an inbox request (`src/inbox/`), check for running work by request ID across all answers and revisions, including handlers awaiting a model with no saved run; stop or wait for them. (evidence: #3545 review-1 0297af915618)
- Split bulk API calls from `ui/inbox.js` (e.g. Undo after Delete all) into batches of at most `MAX_BULK` (1,000) and keep failed IDs for retry. (evidence: #3545 review-1 0297af915618)
- When `ui/inbox.js` adds a row from a single-item GET (e.g. restore), recheck the collection version after it and drop the reply if a live delta removed the item meanwhile. (evidence: #3559 review-1 868a45554818)
- In `ui/inbox.js`, if an action leaves an item outside the active filter (e.g. Unarchive under Archived), remove the stale row and refresh the filtered total instead of scanning every page. (evidence: #3559 review-1 868a45554818)
- In node timing tests such as `tests/task-rows.test.cjs`, enforce a strict millisecond budget only when `PROOFKIN_STRICT_LOAD_BUDGET` is set, as in the release-build `latency` job. (evidence: #3560 ci-1 9516dcfdb982, #3560 review-4 885bfaec9888)
- In `src/schedule.rs`, durably save a scheduled run's running marker before the plan starts, and fail the start if the save fails. Keep the checkpoint link until the schedule records the result. (evidence: #3789 review-2 ec7a6c3f7f35)
- In `ui/inbox.js`, draw rows inside a closed `<details>` fold or group only when it opens (on `toggle`), and draw them a page at a time. Take ids, counts and find matches from request data, not mounted rows. Give test stubs such as `inboxFindOnPage` every method the code calls, such as `refresh()`. (evidence: #3560 review-3 98ed846b280b, #3560 review-4 885bfaec9888)
- In `src/factory/`, when a write depends on a reservation (a draft name from `begin_draft`, an improvement in progress), check and take it under the same lock in the same step as the commit, and make every writer of that draft honor it, including `update_state` and `save_draft`. (evidence: #3598 review-1 b2d3d2d4aec3)
- In `src/factory/`, reserve before reading the snapshot the work builds on, or validate an already-read one under the reservation lock, as `improve::reserve` does for a `Material`. Release the reservation if validation fails. (evidence: #3598 review-1 b2d3d2d4aec3)
- Make every end of a background factory task in `src/ui/factory.rs`, including save or `runner::fail` errors and orphan cancels, clear its persisted marker (such as `web_evaluation`) and publish a terminal event. Retry finalization after a lock timeout; don't drop the result. (evidence: #3598 review-1 b2d3d2d4aec3)
- When a dialog guard in `ui/app/10-core.js` warns about unsaved edits, compare every field, including selects and checkboxes. Clear the tracking when code resets a form, as `endSkillEdit` in `ui/tools.js` does. Let forms such as the lessons-repair worker picker opt out. (evidence: #3599 review-1 7813a145b682)
- When you change confirm or dialog-guard behavior in `ui/app/`, update `tests/signoff_changes.test.cjs`. Then run `cargo test --locked --test ui the_signoff_card_lists_work_and_renders_the_patch_as_text` by name. It failed on Linux and Windows CI. (evidence: #3599 ci-1 62a118a0a4ca)
- When stand-in routing in `src/standin/responding.rs` reads attachments, add a regression test: in a listed place set to `StayQuiet`, an off-topic question that doesn't mention the owner, sent with a document naming a topic, still gets no reply. Attachment text must not make it on-topic. (evidence: #3597 review-1 7bc35b2f73a1)
- In `src/attachments/m365.rs`, treat an empty or null `sensitivityLabel` as `unlabeled`, as `src/workiq/content.rs` does. Only a missing label is `unknown` and refused. Test both cases with `unlabeled` allowed. (evidence: #3597 review-2 1dfa19bd0ebe)
- Ground stand-in answers only in the owner's sources. Use an asker's attachment to understand the question, never as a source. If only the attachment can answer, take a message. Attachments are untrusted (`docs/trust.md`). (evidence: #3597 review-2 1dfa19bd0ebe)
- When you tighten what `release::load` in `src/factory/release.rs` accepts, keep a recovery path for old records: `catalog::to_evaluate` and `catalog::pending` must still list them so a full re-evaluation replaces the stale request. `answer` refuses approval and rejection. (evidence: #3651 review-1 a8090564b310)
- In `src/standin/missing.rs`, never hide **Add a topic…** or its links just because `possible_never` guessed a never-answer subject. Its synonym groups match everyday developer words such as raise, private, secret and credential. Add tests with ordinary questions that use those words. (evidence: #3649 review-1 26125f653d42)
- When code reads files from the checkout on every step, such as repository skills under `.proofkin/skills/` in `src/repository_skills.rs`, check the file size in its metadata before reading it. Refuse files over twice the limit right away, because CRLF can at most double a file. (evidence: #3672 review-1 350b914e3078)
- When you change what the web UI reads while idle, on a live change or on reconnect, update `tests/live_volume.test.cjs` and run `cargo test --locked --test ui an_idle_page_reads_no_collection_and_a_change_or_reconnect_reads_only_what_changed` by name. It failed on Linux and Windows CI. (evidence: #3671 ci-2 b5a364683f9f)
- When you change a form dialog in `ui/standin.js`, check it against the form rules in `docs/ux-guidelines.md` and update `tests/dialogs.test.cjs` to match. Otherwise the `ux` check's Form dialogs section fails. (evidence: #3671 ci-1 f62db41956da)
- In `src/pulls/ci/comments.rs`, keep a writer's 'don't change X' limit for every later CI-fix round of the pull request, not only comments posted after the failed head's commit time. Only a 'wait for main' request may end when the round takes a newer main. (evidence: #3673 review-1 6e151d091ff6)
- When `src/pulls/ci.rs` decides whether failures are shared with main, treat any unparsed failure record, such as a TAP `not ok` line, as unknown. Normalize test names across cargo output and the `TEST FAILED lib::...` fallback before comparing, and test both format orders. (evidence: #3673 review-2 14ade52c8c44)
- Keep polling a pull request head that waits for main, and keep it eligible for a base update, even after rounds use up the model-round budget. Check the `can_fix_ci` callers in `src/agent/pull_requests.rs` so a held retry still runs after main recovers. (evidence: #3673 review-2 14ade52c8c44)
- In `src/chats/`, don't treat a memory item name such as `i1` as a lasting identity. A rebuild of missing or corrupt memory in `src/chats/memory/update.rs` starts from `Memory::default()` and reuses names. Record a rebuild generation, and make older receipt lookups fail after a rebuild. (evidence: #3963 review-1 52838a4f1a6c)
- When a chat link in `ui/app/` cites a turn by its answer, find the matching question. If the question is on an earlier history page, load that page and then focus the turn. Test the case where a page starts with the answer and its question is on the page before. (evidence: #3963 review-1 52838a4f1a6c)
- In `ui/app/` panels such as What it remembers in `ui/app/23-chat-memory.js`, decide whether a panel is open by checking if it is shown. Don't check whether its data has loaded: a request that is still running would make an open panel look closed, so the panel would clear or lose its highlight. (evidence: #3963 review-1 52838a4f1a6c)
- In `src/pulls/ci.rs`, a job that hit its own `timeout-minutes` gets one free re-run as GitHub's failure. If the re-run times out again, treat it as the change's (a hanging test or slower build) and send its log to a CI fix. (evidence: #3968 review-1 5b11588eb318)
- Install a plan run's checkpoint persistence, such as the `RunPauses::set_keep` callback, before `spawn_plan` in `src/plan/controls.rs` exposes its control. Otherwise, reject wait changes until persistence is ready, so an accepted wait release can't be lost on restart. (evidence: #3967 review-1 a2233de72a74)
- In `src/ui/plan_controls.rs`, save each wait change's audit event, in order, together with the checkpointed wait transition, and replay unpublished events on restart. Append audit events under the `starting` lock so a release can't appear before the `run_after` event that added its wait. (evidence: #3967 review-1 a2233de72a74)
- Don't read saved runs from disk (e.g. `waits::known_plan` reading every `run.json`) while holding the global `starting` lock in `src/ui/plan_controls.rs`. Validate first, then take the lock, re-fetch the running control and recheck the dependency graph. (evidence: #3967 review-1 a2233de72a74)
- When code rewrites plan step targets (e.g. `src/fix_main/placing.rs`), check peer eligibility on effective step settings, including plan and agent model defaults, not the raw step; keep the original plan text unchanged. (evidence: #3969 review-1 92ee3b2a599b)
- When placing plan steps ahead of time, don't assume dependencies come earlier in the text: plans allow forward dependencies. Place predecessors first or reconcile in a second pass so reviewers are kept apart from authors. (evidence: #3969 review-1 92ee3b2a599b)
- When a lasting placement rewrite picks a fallback member, ignore temporary capacity load such as full queues, and let runtime placement wait for capacity. Still skip paused members. Kept-off members can't count as alternatives in `src/plan/placement.rs` draining checks. (evidence: #3969 review-1 92ee3b2a599b)
- When changing how drafted plans get step timeouts (conventions, fan-in steps, `src/plan_draft.rs`), run `cargo test --locked --lib plan_draft::tests::a_drafted_fan_in_step_gets_the_conventions_timeout` by name; it compares the drafted timeout exactly. (evidence: #3940 ci-1 aa919874180c)
- In `src/runs.rs`, if a ship step's opening checks timed out and CI must decide, keep claims `Pending` while the step runs. Don't count them proven if it fails, for example when the PR closes unmerged. Find affected claims from the shipped work's test coverage, not by matching check names. (evidence: #3971 review-1 2f9d21eba7c3)
- When a PR step records results while opening (e.g. check timeouts from `open_on_latest_base` in `src/agent/pull_requests.rs`), save them in the PR update record. Restore them on the resume path after a worker restart, which skips opening, and add a restart regression test. (evidence: #3971 review-1 2f9d21eba7c3)
- In `ui/plan-graph.js`, carry `t.progress.opening_warning` through `fromTasks` as `openingWarning` into the card's lines, so the warning shows while a step runs. Don't render `t.note`, which only hides repeated text. Add a live-card case to `tests/plan_graph.test.cjs`. (evidence: #3971 review-1 2f9d21eba7c3)
- When changing what the first view draws (e.g. inbox rows), update `tests/perf-page.cjs` and `tests/inbox-rows.test.cjs`, then run `cargo test --locked --test ui the_first_view_keeps_its_element_budget_at_todays_volume` by name; it failed on all CI test parts. (evidence: #3993 ci-2 0576bce239f4)
- Load Windows system DLLs such as `icu.dll` at runtime and return `None` if missing, never with a static `#[link]` that stops the binary from starting. Don't treat a `TZ` value as an IANA name only because its characters look valid: POSIX rules like `UTC-2` invert the offset. (evidence: #3993 review-1 b8788d961309)
- When scheduling a plan, warn instead of error only for uncertainty an eligible offline allowlisted peer causes: branch routes in `src/plan/checking.rs`, and the guard's `tracker_repo_unknown` in `warn_of_unknown_repos` (`src/ui/ops.rs`). (evidence: #3993 review-1 b8788d961309)
