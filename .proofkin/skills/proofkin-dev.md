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

- For PR or batch merge `gh` calls, round counts or 'waiting for a person' wording in `src/pulls.rs` or `src/agent/pull_requests.rs`, update `tests/fixtures/pull_review_gh.cjs` and run affected `tests/pull_reviews.rs` tests by name; mismatches time out. (evidence: #1719 check-1 29d8642942b0, #2579 ci-1 b58a8fb5a9f6)
- In `src/tracker`, never create issues if existing-issue reads fail or return unknown, including start and continuation; fallback creates duplicates. (evidence: #1801 review-1 f18c35e2f28c)
- When background tasks write profile-store fields, compare only tested fields in `tests/agents.rs`; whole-store `assert_eq` flakes on concurrent writes. (evidence: #1812 review-1 e91691c3f7f5)
- Pass `ux` for changes to `ui/app.css` or `ui/app/` scripts; it checks every screen at multiple widths including 1024 px in both themes. (evidence: #1837 ci-1 27d436d4263c)
- Make screen-open API calls work against the seeded e2e agent or quietly handle missing features. Error toasts fail `ux`; fix the request, not toast colors. (evidence: #1837 review-1 608e0020d21d)
- Rename UI labels crate-wide, including CLI hints in `src/start.rs` and `src/main/` and shared feed, audit and cancellation text. Change display only; preserve stored values such as task via `Develop`. (evidence: #1876 review-1 fe221eeb4e16)
- For Azure Repos `az` changes, update `tests/fixtures/azure_repos_az.cjs`, retain `state.lock` around every call and run affected `tests/azure_repos.rs` tests by name. (evidence: #1895 ci-1 4a99f0995c5a)
- For machine group hours charts, cost checks, capacity proposals or upgrade notes, update and run `node tests/machine-charts.test.cjs` and `node tests/capacity-proposal.test.cjs`; CI runs both via `ui::`. (evidence: #1907 ci-1 e1b9a5acf690)
- Protect paths such as `.proofkin/**` by checking actual PR or step changes, not literal paths in plan, review or resume text (`src/ui/develop/never.rs`). (evidence: #1913 review-1 2bfd2e417e07)
- In `src/agent/slots.rs`'s `order_queue`, prioritize only within each requester's tasks. Preserve arrival order across bosses unless the owner sets `proofkin agent limits --honor-priority all`. (evidence: #1912 review-1 c28f36702b3b)
- Treat peer names and text as untrusted in owner-authored PRs, issues and comments; neutralize mentions, links and Markdown, e.g. with inline code. (evidence: #1990 review-1 2bdcf4500857)
- When rerouting waiting steps in `src/plan/running.rs`, keep non-allowlisted pins failing with 'not connected'. Run `agents::plan_steps_after_a_failure_are_skipped` by name. (evidence: #2023 review-2 1b226d775329)
- When changing timeout coverage in `src/plan/step_clock.rs`, separately limit paused states such as merging (conflict resolution and Claude/Codex runs lack limits). Cap only covered time in `src/plan/absences.rs`'s `absences::expected_ms` to avoid placing work across absences. (evidence: #2023 review-1 9e6d9e8fc2c9, #2088 review-1 e4c1cb9af67d)
- In `src/presence.rs`, learn absences only from agent uptime; counting restart outages as watched misclassifies them as presence. (evidence: #2023 review-1 9e6d9e8fc2c9)
- Include all visible button text, badges and counts in `aria-label` or omit it to pass `ux` axe `label-content-name-mismatch`. (evidence: #2083 review-1 b9776810c182)
- Seed new `/api/state` UX fixture data in `e2e/agent/start.mjs` too; live peers SSE replaces `state.squads`. Check newly rendered UI, such as the Knowledge list in `ui/app/50-health.js`, whenever agent seeds change. (evidence: #2083 review-1 b9776810c182, #2604 review-1 64c39efefda5)
- In `ui/app`, time-limit only button-awaited requests via `limitedFetch`, not all `api()` calls; busy-agent page loads like `/api/state` and `/api/ops` can exceed 15 s. (evidence: #2090 review-1 8469fa5b5f27)
- Document each new owner-local stand-in file and retention period in `docs/stand-in.md`'s 'Kept, on the owner's machine only' table; update 'Not kept' as needed. (evidence: #2174 review-2 f800b62d2ff7)
- Cap background model runs by case count and frequency. In `src/standin/going_live.rs`, rerun topics changed by Proofkin writes only after changes settle. (evidence: #2174 review-1 13e7c9abed97)
- In `src/repo_connect.rs`, confirm with the displayed content or hash, commit exactly what the owner saw and refuse changed derived content or branch files. (evidence: #2173 review-1 030b5e332de2)
- Avoid rereading all turns during periodic rebuilds in `src/chats/memory/update.rs`; prompts and judge calls otherwise grow quadratically. (evidence: #2198 review-1 a47a445426e2)
- Stop background Work IQ stand-in jobs before they consume the live stand-in's reserved share of the daily `Purpose::StandIn` budget. (evidence: #2186 review-1 005ded2129d4)
- Use a folder's configured GitHub account (`repo-accounts.json`) for every repository operation, not just cloning. (evidence: #2206 review-1 6d72f34c6b47)
- In `src/agent/`, verify quota-exempt follow-up tasks against peer-recorded facts such as the original branch or PR, never requester labels. (evidence: #2231 review-1 85cbf2a80266)
- When `src/plan/` skips peers at reported limits, test skips separately. Use unforeseeable refusals such as usage caps in `tests/ui.rs` and `tests/agents.rs` refusal tests. (evidence: #2231 review-2 10df7a92980a)
- Guard every tracker write by the run's repository, including UI actions in `src/ui/checks.rs`; audit `tracker::open_for` callers. In `src/tracker/guard.rs`, block or defer writes at check, start and resume if `work_repositories` is empty. The default tracker may be public. (evidence: #2233 review-1 1fb2f4d6a3e4, #2233 review-2 4f76614b586e)
- In `src/agent/connections.rs`, reset drop or absence counts once a returning member holds the step and stays connected a while; isolated sleeps must not rerun long steps. (evidence: #2301 review-1 ce6641e49f2d)
- When moving profile folders in `src/work_dir.rs`, update digital workers' copied share paths in `src/workers.rs` too. (evidence: #2399 review-1 7084370be751)
- Use Unicode-safe APIs for Windows registry values such as `PATH`; round-tripping through `reg.exe` and `reg add` corrupts non-ASCII text. (evidence: #2399 review-1 7084370be751)
- Honor process `PROOFKIN_HOME` when locating the Windows home from WSL in `src/machine_link.rs`; otherwise tests write to the developer's real home. (evidence: #2399 review-1 7084370be751)
- Use `crate::awake`, not `SystemTime`, for awake-limited segments in `src/run_ledger.rs` and `src/run_bottlenecks.rs`; exclude sleep from wait and model time. (evidence: #2407 review-1 0df675388bb9)
- Match selection claims in `evidence/claims/` and `docs/` with code and a test where candidate picks differ, or reword the claim. (evidence: #2407 review-1 0df675388bb9)
- In `src/plan/waits.rs`, ignore comparison-only paths like 'as X already does', allowing 'already', 'also' and plural 'do'. After overlap changes run `cargo test --locked --lib plan::waits`. (evidence: #2440 check-1 47bcbc7d34ae, #2542 review-1 70dae533a894)
- Count develop holds in `src/develop.rs`'s `held()` to prevent archival. Release them on end, cancel, timeout, delete and auto-archive in `routes.rs`, including `src/ui/develop/holds.rs` merge holds. (evidence: #2436 review-1 17cbe1ca6e31)
- Keep per-session abort handles for detached develop `tokio::spawn` tasks such as `src/ui/develop/drafts.rs`; abort on delete to release model and work guard. (evidence: #2436 review-1 17cbe1ca6e31)
- Check `Event::new`'s `MAX_DRAFTED_CHARS` before relying solely on events for model input; put content first or provide a full-read tool. (evidence: #2436 review-1 17cbe1ca6e31)
- Keep `src/llm/policy.rs` and `bridge/index.mjs`'s `commandRefusal` aligned. Check whole commands for home access via directory changes, relative paths, `%HOMEPATH%`, `GetFolderPath`, `~` and wildcards. (evidence: #2441 review-1 96342d01d49b)
- In `src/agent/tasks.rs`, name protected files changed by a step and allow remaining model retries like the conflict-marker check; don't fail immediately. (evidence: #2441 review-1 96342d01d49b)
- When blocking `.proofkin` commands, allow review reads via Git revisions such as `git show HEAD:.proofkin/x.md`, `origin/main:` and `:path`. (evidence: #2441 review-1 96342d01d49b)
- In `src/plan/fan_in.rs`, skip covered patches only if built on the shared predecessor's current version; parallel steps may predate a sign-off redo. (evidence: #2461 review-1 6fa5f0ebe3ab)
- Route `git apply --3way` deletions, renames and missing index paths in `src/worktree.rs` to the model as conflicts; don't propagate failure via `?` in `src/agent/tasks.rs`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- Make every UI editor of list-valued step fields like `apply=` edit the full list or be read-only, including `ui/plan-builder.js` and `ui/plan-designer.js`'s `setApply`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- For built-in inbox handler changes in `src/inbox/actions/builtin.rs`, update exact handler and triage-kind lists in `src/inbox/actions/tests/assigned_work.rs` and run those tests by name. (evidence: #2453 ci-1 1958a16c8d83)
- Redact all posted or saved inbox model output, including nested `at` thread text; `..proposal` can leak untouched fields into posts and `runs.json`. (evidence: #2453 review-1 d32f0b5c6296)
- Charge daily caps such as `max_reviews_per_day` before every model call, including failed or unparseable attempts, to bound retries. (evidence: #2453 review-1 d32f0b5c6296)
- In `src/inbox/actions`, pass model text derived from untrusted issues or messages as data like `ItemText`, never as owner instructions. (evidence: #2450 review-1 be7cf65b7cd8)
- In `src/inbox/actions/engine.rs`, record a failed run and continue after a request's GitHub read fails, including 404/410; don't block other requests. (evidence: #2450 review-1 be7cf65b7cd8)
- Read policy from the work repo, not a separate tracker. For shared trackers use the triage-named work repo among sharers; skip ambiguous issues. (evidence: #2450 review-1 be7cf65b7cd8)
- Persist empty new run fields distinctly from missing legacy fields (`Some(empty)` vs `None`); legacy fallback can otherwise restore released holds on resume. (evidence: #2485 review-1 ac813387b61d)
- Find holds by audit step and PR or save them with the run; only `merge=hold` sets the audit run field. (evidence: #2485 review-1 ac813387b61d)
- Test resume persistence end to end: create via API or UI, end, resume and verify; cover release before resume and chained resumes. Hand-set fields miss broken saves. (evidence: #2485 review-1 ac813387b61d)
- In `bridge/index.mjs`, fail Codex turns only on `turn.failed`; `error` also signals automatic stream retries. (evidence: #2537 review-1 f9d18e7c0fa3)
- In `src/llm/timing.rs`, close open Copilot tools when each attempt returns, not at `finish()`; aborts, errors and lag can lose end events. (evidence: #2537 review-1 f9d18e7c0fa3)
- Keep pending retries, waits and open rate-limit starts in `finish()` even without turns, like bridge `closeTurn()`; otherwise 429 failures lose provider time. (evidence: #2537 review-1 f9d18e7c0fa3)
- For `ui/app/` script changes, update and run whole-app Node tests (`tests/develop.test.cjs`, `early_events.test.cjs`, `stream_delay.test.cjs`, `ui_reconnect.test.cjs`) and `cargo test --locked --test ui a_sliced_app_js_function_calls_helpers_from_outside_its_slice`. (evidence: #2538 ci-1 50262277e23e, #3434 ci-1 5ced16fdb84c)
- Set every current struct field and update all affected literals in `src/` and `tests/*.rs` when adding fields. Run `cargo clippy --all-targets` for E0063. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73, #2544 check-1 60e628de26be)
- Check each reviewer's latest state for requested changes; `reviewDecision` can be null without required reviews. (evidence: #2538 review-1 6776d6971993)
- Guard every work-content send to personal or unknown machines. Carry work-folder output labels through sign-offs and later steps; filter PR reviewers and approvers too. (evidence: #2452 review-1 7d9d072d32be)
- Run `check_clone` for every clone, including repo connect's reading copy; `link_url_unchecked` bypasses it. (evidence: #2452 review-1 7d9d072d32be)
- Fail closed: token-connected repos may be work; `MdmUrl` or `WorkplaceMdmUrl` alone doesn't prove a machine is managed. (evidence: #2452 review-1 7d9d072d32be)
- Match MCP reads and fakes to the pinned package's actual fields; in `src/devbox_wake.rs`, `@microsoft/devbox-mcp` returns start IDs in `name`, not `operationId`. (evidence: #2541 review-1 1d04416e754f)
- Make shared placement side effects in `src/plan/routing.rs`'s `pick_peer` opt-in for `squad_choice_with` callers; read-only image and task checks must never wake machines. (evidence: #2541 review-1 1d04416e754f)
- For image dialog or `guardDialog` wiring changes, update `tests/message_images.test.cjs`'s regex and run `ui::message_boxes_attach_images_and_show_the_images_sent_full_size`. (evidence: #2542 ci-1 7c743954755c)
- In `src/fix_main.rs` and `src/fix_main/revert.rs`, retry transient GitHub reads after drafting or keep the draft through a normal `TICK`; avoid `failed()`'s 30-minute `RETRY_MS`. (evidence: #2542 review-1 70dae533a894)
- In `src/inbox/actions/follows/listen.rs`, stop the entire `gh webhook forward` process tree via process group or job object. Await exit before replacement; `kill_on_drop` stops only `gh`, leaving duplicate hooks. (evidence: #2539 review-1 3161de3ddf26, #2801 review-1 c29d02ab2569)
- Keep `bridge/index.mjs`'s `CLOSING` and `src/boundary.rs`'s `CLOSING_TAG` aligned. Escape and test partial `external_content` closing tags even without the final `>`. (evidence: #2539 review-1 3161de3ddf26, #2791 review-1 81fad43f40b5)
- In `src/plan_draft.rs`, add text before check-and-retry or recheck afterward; match parser trimming and length limits. (evidence: #2539 review-1 3161de3ddf26)
- Document visible changes in matching `docs/` pages, using `README.md` only for new areas. Don't add `CHANGELOG.md`; merged PRs supply release notes. (evidence: #2546 review-1 fa68ed858fb2)
- In `src/tracker`, query `isMinimized` and `minimizedReason` and exclude maintainer-hidden issue comments from task input. (evidence: #2546 review-1 fa68ed858fb2)
- Read `cache_warnings()` and other Worktree warnings in every caller, including `Worktree::for_pull_request` rounds in `src/agent/pull_rounds.rs`, `pull_requests.rs` and `src/pulls/ci.rs`. (evidence: #2546 review-1 fa68ed858fb2)
- After nesting UI elements in `ui/app/`, ensure box and tag locators in `e2e/ux/pages.mjs` and `e2e/tests/` still match exactly one element. (evidence: #2581 ci-1 d99f310796d7)
- For `e2e/ux/rules.mjs` or rule-message changes, update `e2e/tests/self-test.spec.mjs` and `e2e/tests/dialog-contract.spec.mjs` expectations. (evidence: #2604 ci-1 1f1a1cfa0106)
- For `ui/` dialog name, focus or announcement changes, update and run `node tests/standin_setup.test.cjs`; CI runs it via `ui::`. (evidence: #2604 ci-2 a05f2d289bf5)
- For parser header options, step kinds or description changes, update `ui/plan-text.js` with one short line each and run `cargo test --locked --lib plan::parsing::the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes`. (evidence: #2616 ci-1 6abf5d924db9)
- Meet every acceptance criterion in issue-closing PRs despite narrower reviews; include required drafter checks in `src/plan/conventions.rs` and test each named exception. (evidence: #2616 review-1 23f7c80f64c6)
- In `src/inbox/actions` and `src/ui/inbox.rs`, retain loaded handlers, allowlist, squads or catalog on read failure; show a redacted section error, not empty data. Permit fallback POST choices without the failed read. (evidence: #2696 review-1 aec288e16fc5, #2696 review-2 1b89f789b0d9)
- Base inbox Retry on recorded proposal state and digest, not HTTP success. Test failed Approve. Never retry completed, partial, uncertain or changed actions; explain and offer a safe next step. (evidence: #2696 review-1 aec288e16fc5)
- Atomically publish fake-tool locks and stale-lock breakers with owner via temp file then link/rename. Verify ownership before unlinking; delay publishers in tests to ensure two waiters can't proceed. (evidence: #2707 review-1 356f8d4b41a6, #2707 review-2 fcb622f8a918)
- Detect inbox reassignments from each changed item's revision history. Test owner to other to owner and ordinary edits in sources like `src/inbox/sources/azure.rs`. (evidence: #2703 review-1 e73e5f57cdea)
- In `src/inbox/actions/rule_of_two.rs`, count Plan as externally mutating unless enforced internal-only; plans can write trackers or ship PRs. (evidence: #2703 review-2 dd92e8e684db)
- Run repository tools only with network and non-scratch writes blocked. Report and refuse unenforceable runs in `src/hooks_check.rs`; detection-only work may proceed. (evidence: #2705 review-1 fd85f0696796)
- Reject or rewrite changed paths starting with `-` before passing them in tool argv (`src/hooks_check.rs`); test a harmless option-like path. (evidence: #2705 review-2 0c31e556a1e7)
- When a scanner or review finds a security gap, fix the runtime code; don't weaken docs or evidence claims. (evidence: #2705 review-2 0c31e556a1e7)
- Prefer small uploaded failure summaries in `src/fix_main`; full CI archives can exceed 100 MiB. Bound downloads and test an oversized report. (evidence: #2708 review-1 bd533a0eaf85)
- Give work-starting UI POSTs a stable idempotency identifier per pending attempt; renew on input change so lost replies can't duplicate work. (evidence: #2737 review-1 362786a3703e)
- Set `irreversible: true` for confirmations notifying others or acting on GitHub (UX rule 8). For Cancel-first dialogs, change `tests/*.cjs` focus checks from `#confirm-ok` to `#confirm-cancel` and run affected `ui::` tests by name. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391, #2836 review-2 232705742d78)
- Show hosts on all untrusted links in `ui/markdown.js`, including `mdLink` and `chatRefs` issue/PR refs via `mdRefs`. Test both ref types; preserve trusted rendering. (evidence: #2738 review-1 cf46291ca185)
- For `ui/markdown.js` rendering changes, update Node text assertions such as `tests/inbox_back.test.cjs` and run their `ui::` tests by name. (evidence: #2738 ci-1 19581bbaee29)
- In `src/plan_draft/decisions.rs`, don't flag owner-requested `// decision:` changes as dropped errors, or provide working acceptance; `planDraftProblems` in `ui/app/45-playbooks.js` blocks Run plan. (evidence: #2789 review-1 b4fdc432aa50)
- Apply Markdown rules to raw HTML in `src/outbound.rs`: append ` (host)` to `<a href>` text differing from its address, treat `<image>` as `<img>` and test inline and HTML-block forms. (evidence: #2791 review-1 81fad43f40b5)
- Match host rendering in outbound filters: strip blockquote `>` markers before parsing HTML ranges; recognize Azure Repos `![alt](url =WxH)` images even with empty alt. (evidence: #2791 review-1 81fad43f40b5)
- For `ui/standin.js` changes, update `tests/standin.test.cjs` and run affected `tests/ui.rs` wrappers (`answer`, `messages`, `reading`, `compose`); Node needs section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- Apply UI replies only to the state acted on. In `ui/standin.js`, change selection or focus after awaiting only if the entry remains selected. In `ui/app/` POST handlers, focus the card with `tabindex="-1"` if rerendering removes its focused button. (evidence: #2794 review-1 3540996ab28c, #3350 review-1 2ad1403ff463)
- Merge stand-in replies like `ui/standin.js`'s `standinLogReplace`: clear omitted optional `Entry` fields like `mark`, retaining absent queue-only fields like `no_draft`. (evidence: #2794 review-1 3540996ab28c)
- In `src/workiq/stdio.rs`, share one setup-to-response deadline. Kill and await CLI exit on write timeout; drop only the waiter on response timeout (`stop_if_hung` requires no waiters). Cancel queued writes without partial lines. (evidence: #2793 review-1 01c95ca9e12d)
- Clear newer-peer lists containing any unknown (`Other`) value so summaries fall back to generic text, including sources in `src/tool_progress.rs`. (evidence: #2793 review-1 01c95ca9e12d)
- For peer tool-summary changes, update `tests/chat_workiq.test.cjs` and `tests/ui.rs`; run `ui::a_peers_tool_summary_shows_live_in_the_asking_chat_and_goes_with_its_turn`. (evidence: #2793 ci-1 9a1947745f48)
- When `docs/` summarizes a multi-issue or multi-PR rule, cite every source named by the issue beside the heading. (evidence: #2800 review-1 45f77986a7ba)
- In `src/github_events.rs`, match numbered PR deliveries only by number; reserve head/branch fallback for unnumbered events to avoid waking unrelated PRs. (evidence: #2801 review-1 c29d02ab2569)
- When lengthening polling for event wakes, retain the first short `pulls.poll()` read and add cache-invalidating wakes for every input; late subscribers miss connect wakes. (evidence: #2801 review-1 c29d02ab2569)
- Match PR conditions on `proofkin/queue/**` pushes for merge-required `windows.yml` jobs. Keep `ci.yml`'s `windows` call PR-only to avoid mutual cancellation. (evidence: #2811 review-1 860430128066)
- Select only peers advertising the `LlmTask` provider; `send_task_with` in `src/agent/delegation.rs` rejects others and saved preferences can repeatedly select them. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- Reserve and persist restartable delegated task IDs before sending. Resend identical requests on recovery; `begin_serving` replays cached results only on full matches. (evidence: #2837 review-1 d9654542a84a)
- Compare snapshot processes by PID, start time and Windows parent via `identity()` in `src/agent/workspace.rs` and `tests/agents.rs`; Windows immediately reuses PIDs. (evidence: #2837 ci-1 61e148cd4f79)
- Break multi-repo tracker rank ties by creation time before issue number, including nested rows in `ui/app/60-workiq.js`, `ui/plan-tree.js` and `src/tracker/suggest.rs`. (evidence: #2836 review-1 59a9f9ebbc5c)
- Match server patterns and length limits exactly when `ui/app/` parses or prefills squad, peer or `squad:folder` targets. (evidence: #2836 review-1 59a9f9ebbc5c)
- Clear terminal fields like `finished_ms` and `output` when failed or skipped steps return to Waiting; otherwise Pause, Move and UI treat them as ended. (evidence: #3350 review-1 2ad1403ff463)
- Acknowledge runner actions only after recheck and save. Close requests atomically when scheduling ends; return 409 with a reason for runnerless checkpoints in `src/ui/queued_resume.rs`. (evidence: #3350 review-1 2ad1403ff463)
- When compressing strong-ETag responses in `src/ui/compress.rs`, use weak or encoding-specific tags, update conditional matching and retain `Vary: Accept-Encoding` on 304s. (evidence: #3349 review-1 0c2a932ba449)
- Defer head scripts using `document.body` in `e2e/tests/self-test.spec.mjs` fixtures to prevent UX failures. (evidence: #3349 review-1 0c2a932ba449)
- For inbox script loading or execution changes, update `tests/inbox-page.test.cjs` and run `ui::the_inbox_setup_controls_work_on_the_whole_page_with_its_scripts_in_order`. (evidence: #3349 ci-1 a071c35888db)
- In `src/hook_setup.rs`, restore all reachable base files before hooks, including wrappers, `VAR=1 sh x.sh` prefixes, TOML/JSON/JSONC lefthook files and base-tree globbed `extends`. Fail closed on unresolved dependencies. (evidence: #3352 review-1 8bddd477da3a)
- After hooks in `src/hooks_check.rs`, run Git inside the sandbox or rebuild trusted metadata before host Git touches scratch. Keep the empty hooks directory read-only. (evidence: #3352 review-1 8bddd477da3a)
- Prepend fake-tool directories to `PATH` in tests; replacing it breaks Unix scripts needing tools like `cat`. (evidence: #3352 review-1 8bddd477da3a)
- In `e2e/perf/measure.mjs`, preserve unavailable timings through aggregation when renderer metadata or known task slices are missing; zero bypasses `judge()`'s budget modes. (evidence: #3361 review-1 db8169ee48c1)
- Before `e2e/perf` load measurements, open the intended seed and assert its ID and size; other `startAgent()` sessions can become default. (evidence: #3361 review-1 db8169ee48c1)
- Report the full uncapped heaviest stack path in `e2e/perf/measure.mjs` reports and missed-budget details so the final render function remains visible. (evidence: #3361 review-1 db8169ee48c1)
- Read UI run counts and summaries from `src/runs/index.rs`'s in-memory index, not `RunRecord::list`, which parses every `run.json` per refresh. (evidence: #3356 review-1 d7903fee746c)
- For background-cached APIs, return every field initially with defaults and `state_at_ms: null`. Bound refresh waits and return the current snapshot. (evidence: #3356 review-2 9286cd4dd281)
- In `tests/ui.rs`, use generous immediate-response limits or verify saved state returns before refresh completes; avoid tight wall-clock assertions. (evidence: #3356 check-1 c0b82ae0cc09)
- In `src/fix_main.rs`, check every attempt's job outcomes and timeout annotations before a timeout-only `GithubFailure` verdict. No failed tests isn't proof; exclude human cancels. (evidence: #3360 review-1 fc845c56d629)
- In `scripts/ci_cancelled.py`, read all annotation pages; only `BlobNotFound`, 404 or 410 mean missing logs. Raise other errors. Judge cancellations per job in `windows.yml` and `ux.yml`; `always()` aggregates can fail on cancelled parts. (evidence: #3360 review-1 fc845c56d629)
- Normalize line endings or match single lines in `src/fix_main.rs` repository-text tests for Windows checkouts. (evidence: #3360 ci-1 73adc8e7faae)
- Scope checks in `src/check_scope.rs` with `git diff --name-only --no-renames`; rename detection hides deleted paths. (evidence: #3354 review-1 62e62058bc2d)
- For step-option changes in `ui/plan-text.js` or `ui/plan-suggest.js`, update `tests/plan_suggest.test.cjs` and run `ui::ctrl_space_opens_the_plan_suggestions_at_the_caret`. (evidence: #3354 ci-1 d0386701765c)
- In scrolling flex columns like `ui/app.css`'s `.chat-list`, pair explicit `min-height` with `flex: none` or `flex-shrink: 0` to prevent text overflow and `ux` failures. (evidence: #3355 review-2 fc2f2243cf6e)
- In `src/inbox/actions`, treat missing handlers as inactive; refuse draft sign-off and sending so practice drafts never go live. (evidence: #3355 review-1 be4d7ad99e1f)
- For inbox sign-off refusal changes, update and run affected `tests/inbox.rs` draft sign-off API tests by name; they compare exact replies. (evidence: #3355 ci-2 0f263b1cb808)
- Bind protected-file approval in `src/plan/owner_merge.rs` to the whole patch hash, or hash head, base branch and base commit without a patch. In `src/plan/controls.rs`, deduplicate approvals by all three plus hash so newer confirmations replace stale ones. (evidence: #3353 review-1 178b103a9f5c, #3432 review-1 39f7ec033e28)
- Reload the profile for `src/ui/` owner checks; use the current GitHub account, not the startup copy. (evidence: #3353 review-1 178b103a9f5c)
- For `tests/app-loader.cjs` changes, add focused `tests/app-loader.test.cjs` cases using bare `loadApp({})`, including a test-owned redeclaration. (evidence: #3426 review-1 bf4e32f14c1d)
- Compile Linux-only `os: unix` tests under `#[cfg(unix)]` and skip at runtime elsewhere; `scripts/evidence.py` expects them on all non-Windows runs. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/hooks_check.rs`, hide daemon sockets and their resolved target folders, including Nix, Guix and Docker Desktop WSL sockets. (evidence: #3428 review-1 ce1b05c6eb3e)
- Provide Bubblewrap, writable runtime folders and listeners as needed in `.github/workflows/ci.yml` so sandbox tests run fully; permit skips only locally. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/llm/policy.rs`, canonicalize full original program paths before checking parent grants and full home-folder paths before granting them; do likewise in doctor checks. Never strip `..` textually; `symlink_metadata` checks only the last component. (evidence: #3429 review-1 689c24c358c9)
- Preserve quoted arguments in `src/llm/policy.rs`'s `check_command`; test a granted binary's full path under a home with spaces. (evidence: #3429 review-1 689c24c358c9)
- After pre-merge awaits in `src/plan/merges.rs`, recheck `has_turn`, `unless_stopped` and `may_merge` immediately before merging. (evidence: #3427 review-1 e0b09b173dad)
- Trust hidden Proofkin markers in GitHub comments only from repo writers verified by `Author::counts` or `collaborator_can_write`; anyone can copy markers. (evidence: #3427 review-2 44d1feeef2b2)
- Periodically recheck GitHub-dependent merge holds even at unchanged heads. Keep failed writes like `unresolve_thread` retryable; never report success. (evidence: #3427 review-1 e0b09b173dad)
- In `src/agent/pull_rounds.rs`, when a review round defers check timeouts, apply it on every rerun path (`merge_base_before_push` into `check_clean_merge`, the built-in `deps` early return); keep CI-fix rounds strict and report the warning. (evidence: #3431 review-1 63d9b5655176)
- Preserve and parse `run_check_command` timeout output before warning; earlier Cargo test failures must still fail the round. Test this case. (evidence: #3431 review-1 63d9b5655176)
- Allow generous background-process startup waits in `src/evidence.rs` tests for busy Windows workers. (evidence: #3431 check-1 4bdcb151384a)
- Lock factory agent deletes and moves in `src/factory/store.rs` with the same per-agent lock as release and draft writes. (evidence: #3430 review-1 d893c2f01b22)
- Update `docs/agent-factory/spec/openapi.json`, including `required`, for every newly accepted API request shape. (evidence: #3430 review-1 d893c2f01b22)
- Start housekeeping from normal owner startup, not just `ui::start` in `src/main/agent.rs`; support profiles without `--ui` and signal deletions durably to pages. (evidence: #3430 review-1 d893c2f01b22)
- In `src/tracker/api.rs`, classify blank successful `gh` bodies as unreadable JSON, not CLI failures, so merge rules retry. Test empty and truncated replies. (evidence: #3433 review-1 1bc22d4cf129)
- In `src/plan/merges.rs`, keep queued PRs in place and report a GitHub wait after unreadable-response retries expire; don't fall through to `Waiting::Person`. (evidence: #3433 review-1 1bc22d4cf129)
- For base-dependent PR checks in `src/github/pull_requests.rs`, pin head, base branch and base commit around `/pulls/{number}/files` reads and compare `baseRefChanges`; compare API caps at 300 files. (evidence: #3432 review-1 39f7ec033e28)
- For merge queue or owner-merge changes in `src/plan/merges.rs`, run `cargo test --locked --test pull_reviews a_pull_request_its_owner_merged_while_the_boss_checks_it_leaves_no_note`. (evidence: #3432 ci-1 a7bd359b7000)
- In `ui/app/10-core.js` and `src/ui/versioned.rs`, accept only newer responses and deltas matching cache `since`. Keep versions monotonic across restarts; retry failed event reads with bounded backoff. (evidence: #3434 review-1 7a7e5723e863)
- Check all automatic loads, including `ui/app/70-live.js` events and `loadState`, before documenting card reads in `docs/web-ui.md`. (evidence: #3434 review-2 315ce5acc16d)
- In `src/ui/runs.rs`, read checkpoints before the saved-run index or retry on index-version changes. Test finishing-run handoff between stores. (evidence: #3435 review-1 5aabb3212b6c)
- Before acting on PR failures, verify `ci_started` and no running non-Proofkin checks; `ci_state` can fail mid-run or look settled with empty or Proofkin-only rollups. (evidence: #3494 review-1 7bb4055d86cb)
- Reserve each repository before spawning timer-driven work in `src/ui/repo_lessons.rs`; release afterward to prevent tasks queuing behind `TENDING`. (evidence: #3494 review-1 7bb4055d86cb)
- Check handover support before cancelling a PR round to move its step; `carry_round` supports only review and CI-fix rounds. (evidence: #3493 review-1 3d4883acb079)
- Call `start_log` with the round name for PR slots held without model attempts, including `update_pull_branch`, so `PullSeen::saw` gets `progress.log.round`. (evidence: #3493 review-1 3d4883acb079)
- Retry recovery of unreadable persisted attempt counts in `src/agent/ci_start.rs`; never assume zero. Allow only explicit owner requests meanwhile. (evidence: #3493 review-1 3d4883acb079)
- In `src/ui/pages.rs`, restart pagination if the cursor anchor disappears; allow repeats rather than guessing position. (evidence: #3492 review-1 756778752583)
- Send find and filter chips on every paged or summary `ui/inbox.js` request; reset the cursor when they change. (evidence: #3504 review-2 275989d31253, #3504 review-3 3334f300d015)
- Check collection versions before merging pages in `ui/inbox.js` or `ui/standin.js`; retry stale pages. Recheck after single-item inbox GETs and discard replies if a live delta removed the item meanwhile. (evidence: #3504 review-1 e8bf5560fe77, #3559 review-1 868a45554818)
- Don't rely solely on inbox `revision` for detail freshness; `record_triage`, `retriage_at` and `grade_with` can change fields without incrementing it. (evidence: #3504 review-1 e8bf5560fe77)
- Avoid `CARGO_BUILD_JOBS: "1"` in `.github/workflows/ci.yml`; serial codegen and linking of 43 test binaries slows the four-core runner. (evidence: #3525 review-1 d2f241d29084)
- Keep `failure`, `waits`, `model`, `effort`, `not_affected` and short failed/cancelled `reason` in `src/ui/live.rs` plan summaries. Omit `output`; views use `GET /api/tasks/{id}`. (evidence: #3524 review-1 54fae2bccb40, #3524 review-2 fee84d042670)
- Audit whole-list consumers when paginating UI lists, including `stepRetryChoice` in `ui/app/25-first-steps.js` and `runStatsSaved` in `ui/app/30-squads.js`. (evidence: #3524 review-1 54fae2bccb40)
- For step-card changes, update `tests/step_activity.test.cjs` and `tests/develop.test.cjs`; run `ui::the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff`. (evidence: #3524 ci-1 335dbec7ed47)
- Reload Settings reads when inputs change, including `inbox-repos` on `repo-accounts`. Recheck branch status on timers or reconnect, not just `/api/github` row changes. (evidence: #3544 review-1 c3dfecd04ac2)
- In `ui/app/35-plan-settings.js`, overlay only saves from the current load attempt; earlier saves can overwrite newer changes from other tabs. (evidence: #3544 review-1 c3dfecd04ac2)
- For changes near `github = answer;` or `renderDepsRepos()` in `ui/app/55-github.js`, update `tests/settings.test.cjs`'s regex and run `ui::the_merging_card_turns_taking_over_dependency_bot_pull_requests_on_per_repository`. (evidence: #3544 ci-1 c7e21b33735a)
- For first-view API load changes, update `tests/load-budget.test.cjs` and run `cargo test --locked --test ui the_first_view_keeps_its_load_budget` at both scales. (evidence: #3545 ci-2 53123d4c9b35)
- Before deleting inbox requests, stop or await work by request ID across all answers and revisions, including model-waiting handlers without saved runs. (evidence: #3545 review-1 0297af915618)
- Batch `ui/inbox.js` bulk calls at `MAX_BULK` (1,000) or fewer; retain failed IDs for retry, including Undo after Delete all. (evidence: #3545 review-1 0297af915618)
- In `ui/inbox.js`, remove rows excluded by the active filter after actions and refresh the filtered total; don't scan every page. (evidence: #3559 review-1 868a45554818)
- Enforce strict Node timing budgets only with `PROOFKIN_STRICT_LOAD_BUDGET`, as in the release-build `latency` job (`tests/task-rows.test.cjs`). (evidence: #3560 ci-1 9516dcfdb982, #3560 review-4 885bfaec9888)
- In `src/schedule.rs`, persist the running marker before starting or fail the start. Retain the checkpoint link until the schedule records the result. (evidence: #3789 review-2 ec7a6c3f7f35)
- In `ui/inbox.js`, render closed `<details>` groups on opening `toggle`, one page at a time. Derive IDs, counts and find matches from request data, not mounted rows. Give test stubs like `inboxFindOnPage` all called methods, including `refresh()`. (evidence: #3560 review-3 98ed846b280b, #3560 review-4 885bfaec9888)
- In `src/factory/`, reserve before reading a work snapshot or validate it under the reservation lock; release on failure. Every draft writer, including `update_state` and `save_draft`, must check and take required reservations atomically with commit under one lock. (evidence: #3598 review-1 b2d3d2d4aec3)
- Finalize every background task in `src/ui/factory.rs`, including save errors, `runner::fail` errors and orphan cancels: clear persisted markers and publish terminal events. Retry lock timeouts without losing results. (evidence: #3598 review-1 b2d3d2d4aec3)
- Track all fields, including selects and checkboxes, in `ui/app/10-core.js` unsaved-edit guards. Clear tracking on programmatic resets like `ui/tools.js`'s `endSkillEdit`; allow opt-outs such as the lessons-repair worker picker. (evidence: #3599 review-1 7813a145b682)
- For `ui/app/` confirm or dialog-guard changes, update `tests/signoff_changes.test.cjs` and run `cargo test --locked --test ui the_signoff_card_lists_work_and_renders_the_patch_as_text`. (evidence: #3599 ci-1 62a118a0a4ca)
- Test `src/standin/responding.rs` attachment routing: in a listed `StayQuiet` place, an off-topic question without an owner mention must get no reply even if its attachment names a topic. (evidence: #3597 review-1 7bc35b2f73a1)
- In `src/attachments/m365.rs`, match `src/workiq/content.rs`: null or empty `sensitivityLabel` means `unlabeled`; only missing means refused `unknown`. Test both with `unlabeled` allowed. (evidence: #3597 review-2 1dfa19bd0ebe)
- Ground stand-in answers only in owner sources. Use untrusted asker attachments solely to understand questions; take a message if only the attachment answers (`docs/trust.md`). (evidence: #3597 review-2 1dfa19bd0ebe)
- When tightening `release::load` in `src/factory/release.rs`, keep old records visible via `catalog::to_evaluate` and `catalog::pending` for full re-evaluation and replacement; `answer` must refuse approval and rejection. (evidence: #3651 review-1 a8090564b310)
- In `src/standin/missing.rs`, never hide Add a topic or its links solely on `possible_never` guesses. Test ordinary questions containing synonym matches such as raise, private, secret and credential. (evidence: #3649 review-1 26125f653d42)
- Check metadata before reading checkout files on every step, including `.proofkin/skills/` in `src/repository_skills.rs`. Reject sizes over twice the limit immediately; CRLF at most doubles size. (evidence: #3672 review-1 350b914e3078)
- For idle, live-change or reconnect reads, update `tests/live_volume.test.cjs` and run `cargo test --locked --test ui an_idle_page_reads_no_collection_and_a_change_or_reconnect_reads_only_what_changed`. (evidence: #3671 ci-2 b5a364683f9f)
- Check `ui/standin.js` form-dialog changes against `docs/ux-guidelines.md` and update `tests/dialogs.test.cjs` to pass `ux` form rules. (evidence: #3671 ci-1 f62db41956da)
- In `src/pulls/ci/comments.rs`, preserve writer restrictions across all later PR CI-fix rounds regardless of failed-head commit time. Only 'wait for main' may expire when taking newer main. (evidence: #3673 review-1 6e151d091ff6)
- In `src/pulls/ci.rs`, treat unparsed failures like TAP `not ok` as unknown when comparing with main. Normalize Cargo and `TEST FAILED lib::...` names; test both format orders. (evidence: #3673 review-2 14ade52c8c44)
- Keep polling PR heads waiting for main and allow base updates after model rounds run out. Check `can_fix_ci` callers in `src/agent/pull_requests.rs` so held retries run when main recovers. (evidence: #3673 review-2 14ade52c8c44)
- Record a chat-memory rebuild generation and reject older receipt lookups. `src/chats/memory/update.rs` rebuilds missing or corrupt memory from `Memory::default()`, reusing item names like `i1`. (evidence: #3963 review-1 52838a4f1a6c)
- For `ui/app/` chat links citing answers, locate the matching question, loading earlier history before focusing. Test an answer starting a page with its question on the previous page. (evidence: #3963 review-1 52838a4f1a6c)
- Determine `ui/app/` panel openness by visibility, not loaded data; pending reads must not clear open panels or highlights, including `ui/app/23-chat-memory.js`. (evidence: #3963 review-1 52838a4f1a6c)
- In `src/pulls/ci.rs`, grant one free GitHub rerun for a job's own `timeout-minutes`. Attribute a repeated timeout to the change and send its log to CI fix. (evidence: #3968 review-1 5b11588eb318)
- Install checkpoint persistence via `RunPauses::set_keep` before `spawn_plan` exposes controls in `src/plan/controls.rs`, or reject wait changes until ready so accepted releases survive restart. (evidence: #3967 review-1 a2233de72a74)
- In `src/ui/plan_controls.rs`, checkpoint wait transitions with ordered audit events and replay unpublished events on restart. Append under `starting` so releases cannot precede their `run_after` events. (evidence: #3967 review-1 a2233de72a74)
- Keep saved-run disk reads outside `src/ui/plan_controls.rs`'s global `starting` lock. Validate first, then lock, re-fetch the running control and recheck dependencies. (evidence: #3967 review-1 a2233de72a74)
- For step-target rewrites in `src/fix_main/placing.rs`, check peer eligibility against effective settings including plan and agent model defaults; preserve original plan text. (evidence: #3969 review-1 92ee3b2a599b)
- Preplace predecessors first or reconcile in a second pass; forward dependencies make text order unreliable for separating reviewers from authors. (evidence: #3969 review-1 92ee3b2a599b)
- Ignore temporary load when choosing lasting placement fallbacks; let runtime wait for capacity. Skip paused peers and exclude kept-off members from `src/plan/placement.rs` draining alternatives. (evidence: #3969 review-1 92ee3b2a599b)
- For drafted step timeout changes, including conventions and fan-in, run `cargo test --locked --lib plan_draft::tests::a_drafted_fan_in_step_gets_the_conventions_timeout`; it checks exact timeouts. (evidence: #3940 ci-1 aa919874180c)
- In `src/runs.rs`, keep claims `Pending` while a ship step awaits CI after opening-check timeouts. Never prove them on step failure, including unmerged closure. Identify claims by shipped test coverage, not check names. (evidence: #3971 review-1 2f9d21eba7c3)
- Save PR opening results such as `open_on_latest_base` timeouts in `src/agent/pull_requests.rs`'s PR update record. Restore on worker restart, which skips opening; add a restart regression test. (evidence: #3971 review-1 2f9d21eba7c3)
- In `ui/plan-graph.js`, pass `t.progress.opening_warning` through `fromTasks` as `openingWarning` to live card lines. Don't render deduplication-only `t.note`. Test in `tests/plan_graph.test.cjs`. (evidence: #3971 review-1 2f9d21eba7c3)
- For first-view rendering changes, update `tests/perf-page.cjs` and `tests/inbox-rows.test.cjs`; run `cargo test --locked --test ui the_first_view_keeps_its_element_budget_at_todays_volume`. (evidence: #3993 ci-2 0576bce239f4)
- Load Windows system DLLs like `icu.dll` dynamically, returning `None` if absent; static `#[link]` prevents startup. Don't infer IANA names from `TZ` syntax alone; POSIX rules like `UTC-2` invert offsets. (evidence: #3993 review-1 b8788d961309)
- Downgrade scheduling errors only for uncertainty caused by eligible offline allowlisted peers: branch routes in `src/plan/checking.rs` and `tracker_repo_unknown` in `src/ui/ops.rs`'s `warn_of_unknown_repos`. (evidence: #3993 review-1 b8788d961309)
- In `ui/app.css`, don't clip composer parts that must show whole: errors have no `max-height`, `.develop-status` wraps, `.image-attach` drops its cap while `.attach-pick` is open. Raise the composer's own cap instead. Test clipping with `scrollHeight <= clientHeight`, not `toBeInViewport`. (evidence: #3991 review-1 db1a2dff540e)
- In Playwright layout checks such as `tests/composer_modes_layout.test.cjs`, set every measurement you compare inside one `evaluate`: a live update can move the composer between two `boundingBox()` calls. Run `node tests/composer_layout.test.cjs` only where `e2e/` has Playwright. (evidence: #3991 ci-3 f8db6ef1b519)
- In `src/pulls/ci.rs`, when matching a pull request's failures to main's, compare whole normalized diagnostic blocks, including bodies such as expected/found types or undefined symbols, not just headers and locations. Compare them as an order-independent multiset that keeps duplicate counts. (evidence: #3994 review-1 ee047baf3793)
- In `src/pulls/ci.rs`, a `GATE FAILED <gate> ...` or `##[error]<job> ended: failure` line is never a specific error by itself: `check_errors` records the blamed job in `elsewhere`, and the check matches main only if main's same run fails every blamed job (`blamed_jobs`) with the same errors. (evidence: #3994 review-2 28e9ea245e8f)
- For stalled PRs in `src/agent/pull_requests.rs`, don't record `retry.compared` while any run on main's latest push is unfinished (`MainFailures::pending()`), even with a P0 issue open. Don't call the blocking `ci_log` here: read each job's log once per look (`StalledCi::compare`). (evidence: #3994 review-2 28e9ea245e8f)
- Before `src/fix_main/revert.rs` proposes a revert, treat the fix as still active if any run for the issue is unfinished or has an open or merged PR. This includes replacement plans that stopped and runs waiting on `runs/<id>/auto-resume.pending`, which have no checkpoint but are not final. (evidence: #4014 review-1 3606ca702ab0, #4014 review-2 5f58b223acb1)
- In `src/ui/fix_main.rs`'s `fix_progress`, count a review, `approve`, PR or ship step as shipping if it is running, has an open or merged PR, is in a review round, or is ready (all `after` steps finished) but still `waiting`. Don't count one still waiting on its `after` steps. (evidence: #4014 review-2 5f58b223acb1)
- When parsing a find verdict in `src/fix_main/revert.rs`, treat it as inconclusive if it offers several PRs as alternatives (`#41 or #42`, `, or`, `and/or`, commas, slashes) or two verdict lines name different PRs. A PR named only in the explanation still leaves the verdict. (evidence: #4014 review-1 3606ca702ab0)
- When adding a field to signed evidence (`CheckResult` in `src/evidence.rs`), older verifiers drop unknown fields and re-sign different bytes; `skip_serializing_if` only helps records without it. Clear measurements in `drop_measurements` like `cost`, or send only to peers whose release knows it. (evidence: #4015 review-2 5cdc37c76910)
- Treat toolchain probes in a checkout (`cargo clippy -V`, `rustc -V`) as running repository code. Cargo aliases and a `rust-toolchain.toml` `path` can run folder binaries. Run them in the caller's sandbox, or call trusted binaries without checkout config. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- When parsing check commands (`Selection::of` in `src/toolchain.rs`, `selected` in `src/pulls/ci/rust.rs`), handle each `&&` part on its own. `cargo fmt` keeps its `+toolchain`; compiling parts get CI's release. Treat wrappers and conflicting selectors as unmeasured; find Clippy by command. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- In `src/backlog/`, save a draft from issue text only through `save_draft`: it stays approved only if the tracker account or accounts with write access wrote the whole issue, else it is saved unapproved. Read the issue again before starting. Anyone can write issue text on a public repo. (evidence: #4016 review-1 a4b304143ffe)
- Before `src/backlog.rs` admits a combined plan, count every issue it folds in toward the set size. That includes failed items it retries and issues already running in outside plans. Otherwise the current set can grow past the configured size or start duplicate work. (evidence: #4016 review-2 50c2c886fb19)
- Resolve bare issue numbers in a plan (e.g. folded issues in `src/backlog/follow.rs`) with the run's effective work-repository tracker mapping, not the profile's default tracker. Otherwise the issue's blockers and set limits are skipped. (evidence: #4016 review-2 50c2c886fb19)
- In `src/pulls/reviews.rs`, make the boss's merge check and the worker's round recognize the same verified Proofkin replies and resolvers, using the step's identity. With separate boss and worker accounts, test the case where the boss checks first after upholding a decline. (evidence: #4020 review-1 31d13e1d19bc)
- In `src/pulls/reviews.rs`, before saying a thread was resolved with the step's own account, compare the resolver's login with the step's login. An accepted resolver can also be the boss's account after it upheld a decline. (evidence: #4020 review-1 31d13e1d19bc)
- In `src/pulls/reviews.rs`, keep a verified reopening notice for a review dispute until a later verified marked answer replaces it. Don't check only the thread's last comment, because any reply would make the notice disappear. (evidence: #4020 review-1 31d13e1d19bc)
- Record only what a denied tool call would have written, not what it reads. `bridge/index.mjs` puts denied Edit/Write paths in `refused_writes`, Bash text in `refused_commands`; Rust (`src/llm/copilot/permissions.rs`) uses `Workspace::denied_command`. Return both lists on errors too. (evidence: #4018 review-1 b527ff2e80fa)
- In `src/agent/pull_rounds.rs`, check every refusal against every answer, including `Fixed` ones. Don't resolve a thread as fixed while a refusal remains, and don't drop extra refusals. If you can't tell which thread a refusal belongs to, leave the threads open and report every blocked file and rule. (evidence: #4018 review-1 b527ff2e80fa, #4018 review-2 434524bb0bc4)
- When changing which `.proofkin/` files a round may change (`round_files`), list each file once: a lessons pull request's changes include its file. Run `cargo test --locked --test pull_reviews a_lessons_repair_round_that_changes_a_check_is_refused_unpushed_and_unanswered`. (evidence: #4018 ci-1 9d2884b81bc2)
- When `src/ui/develop/routes.rs` or `ui/develop.js` works out from history what a lead's `run_plan_after` call did, treat truncated results and calls with an unknown outcome as possible starts or keeps, not as failures. (evidence: #4045 review-1 226ecca3eccd, #4045 review-2 d0d7fedb8b33)
- When `ui/develop.js` refreshes a message page it is holding, handle a new page that has no overlap with it, as when 20 or more messages arrive while another tab is shown. Keep expanded items open and update their targets from data such as `earlier_tasks`, still checking identity and cursor. (evidence: #4045 review-3 cf45b46234ef)
- When `/api/state` or other reads use a cached snapshot (`src/ui/live.rs`, `src/ui/cached.rs`), show a write in the very next read: wait for the change's refresh (`read_current`) and stamp files for edits that send no event, like CLI trust-list or knowledge edits. (evidence: #3992 ci-1 497cb21183d0, #3992 review-3 bb78c1b8e279)
- When reordering web UI startup in `src/ui.rs`, store `shared.port` before `tunnel::resume` runs. `resume` compares the saved Dev Tunnel's port with it, and a port of 0 stops remote access from being hosted after every restart. (evidence: #3992 review-2 11567dc15fec)
- When `ui/app/` functions share page state, hold it in a `function` (as `live()` and `inboxCountsShown()` in `70-live.js` do), not a top-level `let`: `tests/app-loader.cjs` runs only function declarations. Run `cargo test --locked --test ui a_burst_of_live_events_redraws_each_affected_pane_once`. (evidence: #3992 ci-2 766ae58bafb0)
- When rebuilding a recovered checkpoint's step cards in `src/ui/plan_runs.rs`, add all missing sibling steps before applying finished states. `add_task` calls `prune_tasks`, so with many live tasks it can drop a finished step before its unfinished sibling exists. (evidence: #4053 review-1 26e49c9a9698)
- When a restart rebuilds plan step cards from a checkpoint (`src/ui/plan_runs.rs`), restore every card field, including `issue` and `plan_issue` from `progress.tracked`. `run_plan_here` skips `show_tracked` on restart, so those fields stay `None` until the run ends. (evidence: #4053 review-1 26e49c9a9698)
- In `ui/app/40-schedules.js`, never drop a save's or action's successful reply because a later read drew first: show it at once, merged around what changed meanwhile. Run `cargo test --locked --test ui live_schedule_reads_coalesce_and_late_replies_preserve_pauses_and_finished_runs`. (evidence: #4053 review-2 f9031fbd60b6)
- If `perf`'s cold-load budget misses after `ui/app/` changes, compare with main's recent runs on the same fixture before changing code: the 10x `GET /api/state` answer swings about 53-132 ms on the same code (#4152), so its 10x budget only warns (`fixture_modes` in `e2e/perf/budgets.json`). (evidence: #4054 ci-1 e481208eca82, #4054 review-2 97726a8a203e)
- In `ui/app/40-schedules.js`, a later-started request isn't a newer snapshot: each request records which parts (`scheduleParts()`) changed on screen meanwhile, and its reply, read or action, fills in only the rest (`mergeSchedule`). A read with a follow-up due may skip drawing, never twice running. (evidence: #4054 review-1 6b19f8ab175c, #4054 review-3 66d675d2f57d)
- When `ui/app/` merges schedule rows from a reply, also keep that reply's `time_zone.offsets` for their timestamps. Otherwise `when()` uses today's offset and shows the wrong hour across a daylight-saving change. (evidence: #4054 review-3 66d675d2f57d)
- In `e2e/perf/report.mjs`, apply a fixture's relaxed warn-only budget mode, such as `fixture_modes["10x"]`, only to slow timings. A missing, failed (`e.failure`) or still-pending (`e.pending_ms`) answer must still fail `perf`; add a test for each case. (evidence: #4162 review-1 89900f9f8384)
- If lead guidance (`skills/lead.md`, `docs/lead-sessions.md`, `src/ui/develop/tools.rs`) has the lead explain something in a turn that asks for approval, pass it as an argument of the request, like `run_plan`'s optional `note` kept in `Approval.why`: `Message::asking` shows only the change summary. (evidence: #4160 review-1 aa747c130787)
- When `Conventions::parse` keeps a bad key in `skipped` rather than failing, make every reader show `skipped`, not only `Err`. This includes round model picks in `src/pulls/round_model.rs` and the folder's `plan_conventions` in `src/ui.rs`, which feeds Settings and Get started. (evidence: #4158 review-1 7ff585fb92c8)
