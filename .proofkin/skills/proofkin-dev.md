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
- In `src/tracker`, never create issues if existing-issue reads fail or return unknown, including start and continuation. Query `isMinimized` and `minimizedReason`; exclude maintainer-hidden comments from task input. (evidence: #1801 review-1 f18c35e2f28c, #2546 review-1 fa68ed858fb2)
- When background tasks write profile-store fields, compare only tested fields in `tests/agents.rs`; whole-store `assert_eq` flakes on concurrent writes. (evidence: #1812 review-1 e91691c3f7f5)
- Pass `ux` for `ui/app.css` or `ui/app/` changes; it checks every screen at widths including 1024 px in both themes. Make screen-open API calls work against the seeded e2e agent or quietly handle missing features; error toasts fail it. (evidence: #1837 ci-1 27d436d4263c, #1837 review-1 608e0020d21d)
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
- Cap background model runs by case count and frequency; stop Work IQ stand-in jobs before the live stand-in's reserved share of daily `Purpose::StandIn` budget. In `src/standin/going_live.rs`, rerun topics changed by Proofkin writes only after changes settle. (evidence: #2174 review-1 13e7c9abed97, #2186 review-1 005ded2129d4)
- In `src/repo_connect.rs`, confirm with the displayed content or hash, commit exactly what the owner saw and refuse changed derived content or branch files. (evidence: #2173 review-1 030b5e332de2)
- Avoid rereading all turns during periodic rebuilds in `src/chats/memory/update.rs`; prompts and judge calls otherwise grow quadratically. (evidence: #2198 review-1 a47a445426e2)
- Use a folder's configured GitHub account (`repo-accounts.json`) for every repository operation, not just cloning. Read policy from the work repo, not a separate tracker; for shared trackers use the triage-named work repo among sharers and skip ambiguous issues. (evidence: #2206 review-1 6d72f34c6b47, #2450 review-1 be7cf65b7cd8)
- In `src/agent/`, verify quota-exempt follow-up tasks against peer-recorded facts such as the original branch or PR, never requester labels. (evidence: #2231 review-1 85cbf2a80266)
- When `src/plan/` skips peers at reported limits, test skips separately. Use unforeseeable refusals such as usage caps in `tests/ui.rs` and `tests/agents.rs` refusal tests. (evidence: #2231 review-2 10df7a92980a)
- Guard every tracker write by the run's repository, including UI actions in `src/ui/checks.rs`; audit `tracker::open_for` callers. In `src/tracker/guard.rs`, block or defer writes at check, start and resume if `work_repositories` is empty. The default tracker may be public. (evidence: #2233 review-1 1fb2f4d6a3e4, #2233 review-2 4f76614b586e)
- In `src/agent/connections.rs`, reset drop or absence counts once a returning member holds the step and stays connected a while; isolated sleeps must not rerun long steps. (evidence: #2301 review-1 ce6641e49f2d)
- When moving profile folders in `src/work_dir.rs`, update workers' copied share paths in `src/workers.rs`. In `src/machine_link.rs`, honor process `PROOFKIN_HOME` when locating the Windows home from WSL; otherwise tests write to the real home. (evidence: #2399 review-1 7084370be751)
- Use Unicode-safe APIs for Windows registry values such as `PATH`; round-tripping through `reg.exe` and `reg add` corrupts non-ASCII text. (evidence: #2399 review-1 7084370be751)
- Use `crate::awake`, not `SystemTime`, for awake-limited segments in `src/run_ledger.rs` and `src/run_bottlenecks.rs`; exclude sleep from wait and model time. (evidence: #2407 review-1 0df675388bb9)
- Match selection claims in `evidence/claims/` and `docs/` with code and a test where candidate picks differ, or reword the claim. (evidence: #2407 review-1 0df675388bb9)
- In `src/plan/waits.rs`, ignore comparison-only paths like 'as X already does', allowing 'already', 'also' and plural 'do'. After overlap changes run `cargo test --locked --lib plan::waits`. (evidence: #2440 check-1 47bcbc7d34ae, #2542 review-1 70dae533a894)
- Count develop holds, including `src/ui/develop/holds.rs` merge holds, in `src/develop.rs`'s `held()`; release on end, cancel, timeout, delete and auto-archive. Keep abort handles for detached tasks such as `src/ui/develop/drafts.rs`; abort on delete. (evidence: #2436 review-1 17cbe1ca6e31)
- Check `Event::new`'s `MAX_DRAFTED_CHARS` before relying solely on events for model input; put content first or provide a full-read tool. (evidence: #2436 review-1 17cbe1ca6e31)
- Keep `src/llm/policy.rs` and `bridge/index.mjs`'s `commandRefusal` aligned. Check whole commands for home access via directory changes, relative paths, `%HOMEPATH%`, `GetFolderPath`, `~` and wildcards. (evidence: #2441 review-1 96342d01d49b)
- In `src/agent/tasks.rs`, name protected files a step changed and allow remaining model retries, like the conflict-marker check. When blocking `.proofkin` commands, allow Git revision reads such as `git show HEAD:.proofkin/x.md`, `origin/main:` and `:path`. (evidence: #2441 review-1 96342d01d49b)
- In `src/plan/fan_in.rs`, skip covered patches only if built on the shared predecessor's current version. Route `git apply --3way` deletions, renames and missing index paths in `src/worktree.rs` to the model as conflicts, not `?` failures in `src/agent/tasks.rs`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- Make every UI editor of list-valued step fields like `apply=` edit the full list or be read-only, including `ui/plan-builder.js` and `ui/plan-designer.js`'s `setApply`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- For built-in inbox handler changes in `src/inbox/actions/builtin.rs`, update exact handler and triage-kind lists in `src/inbox/actions/tests/assigned_work.rs` and run those tests by name. (evidence: #2453 ci-1 1958a16c8d83)
- In `src/inbox/actions`, redact all posted or saved model output, including nested `at` text; `..proposal` can leak untouched fields into posts and `runs.json`. Pass model text derived from untrusted items as data like `ItemText`, never as owner instructions. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Charge daily caps like `max_reviews_per_day` before every model call, including failed or unparseable attempts. In `src/inbox/actions/engine.rs`, record a failed run and continue when a request's GitHub read fails, including 404/410. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Persist empty new run fields distinctly from missing legacy ones (`Some(empty)` vs `None`), or resume restores released holds. Test create, end, resume and verify via API or UI, including release before resume and chained resumes; hand-set fields miss broken saves. (evidence: #2485 review-1 ac813387b61d)
- Find holds by audit step and PR or save them with the run; only `merge=hold` sets the audit run field. (evidence: #2485 review-1 ac813387b61d)
- In `bridge/index.mjs`, fail Codex turns only on `turn.failed`; `error` also signals automatic stream retries. (evidence: #2537 review-1 f9d18e7c0fa3)
- In `src/llm/timing.rs`, close open Copilot tools when each attempt returns, not at `finish()`; end events can be lost. In `finish()`, keep pending retries, waits and rate-limit starts even without turns, like bridge `closeTurn()`, or 429s lose provider time. (evidence: #2537 review-1 f9d18e7c0fa3)
- For `ui/app/` script changes, update and run whole-app Node tests (`tests/develop.test.cjs`, `early_events.test.cjs`, `stream_delay.test.cjs`, `ui_reconnect.test.cjs`) and `cargo test --locked --test ui a_sliced_app_js_function_calls_helpers_from_outside_its_slice`. (evidence: #2538 ci-1 50262277e23e, #3434 ci-1 5ced16fdb84c)
- When adding struct fields, set every current field in all affected literals in `src/` and `tests/*.rs`. Run `cargo clippy --all-targets` for E0063. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73, #2544 check-1 60e628de26be)
- Check each reviewer's latest state for requested changes; `reviewDecision` can be null without required reviews. (evidence: #2538 review-1 6776d6971993)
- Guard every work-content send to personal or unknown machines. Carry work-folder output labels through sign-offs and later steps; filter PR reviewers and approvers too. (evidence: #2452 review-1 7d9d072d32be)
- Run `check_clone` for every clone, including repo connect's reading copy; `link_url_unchecked` bypasses it. Fail closed: token-connected repos may be work, and `MdmUrl` or `WorkplaceMdmUrl` alone doesn't prove a machine is managed. (evidence: #2452 review-1 7d9d072d32be)
- Match MCP reads and fakes to the pinned package's actual fields; in `src/devbox_wake.rs`, `@microsoft/devbox-mcp` returns start IDs in `name`, not `operationId`. (evidence: #2541 review-1 1d04416e754f)
- Make shared placement side effects in `src/plan/routing.rs`'s `pick_peer` opt-in for `squad_choice_with` callers; read-only image and task checks must never wake machines. (evidence: #2541 review-1 1d04416e754f)
- For image dialog or `guardDialog` wiring changes, update `tests/message_images.test.cjs`'s regex and run `ui::message_boxes_attach_images_and_show_the_images_sent_full_size`. (evidence: #2542 ci-1 7c743954755c)
- In `src/fix_main.rs` and `src/fix_main/revert.rs`, retry transient GitHub reads after drafting or keep the draft through a normal `TICK`; avoid `failed()`'s 30-minute `RETRY_MS`. (evidence: #2542 review-1 70dae533a894)
- In `src/inbox/actions/follows/listen.rs`, stop the entire `gh webhook forward` process tree via process group or job object. Await exit before replacement; `kill_on_drop` stops only `gh`, leaving duplicate hooks. (evidence: #2539 review-1 3161de3ddf26, #2801 review-1 c29d02ab2569)
- Keep `bridge/index.mjs`'s `CLOSING` and `src/boundary.rs`'s `CLOSING_TAG` aligned. Escape and test partial `external_content` closing tags even without the final `>`. (evidence: #2539 review-1 3161de3ddf26, #2791 review-1 81fad43f40b5)
- In `src/plan_draft.rs`, add text before check-and-retry or recheck afterward, matching parser trimming and length limits. In `src/plan_draft/decisions.rs`, don't flag owner-requested `// decision:` changes as dropped errors, or provide working acceptance. (evidence: #2539 review-1 3161de3ddf26, #2789 review-1 b4fdc432aa50)
- Document visible changes in matching `docs/` pages, using `README.md` only for new areas. Don't add `CHANGELOG.md`; merged PRs supply release notes. For multi-issue or multi-PR rules, cite every source the issue names beside the heading. (evidence: #2546 review-1 fa68ed858fb2, #2800 review-1 45f77986a7ba)
- Read `cache_warnings()` and other Worktree warnings in every caller, including `Worktree::for_pull_request` rounds in `src/agent/pull_rounds.rs`, `pull_requests.rs` and `src/pulls/ci.rs`. (evidence: #2546 review-1 fa68ed858fb2)
- After nesting `ui/app/` elements, keep `e2e/ux/pages.mjs` and `e2e/tests/` locators matching exactly one element. For `e2e/ux/rules.mjs` or message changes, update `e2e/tests/self-test.spec.mjs` and `e2e/tests/dialog-contract.spec.mjs`. (evidence: #2581 ci-1 d99f310796d7, #2604 ci-1 1f1a1cfa0106)
- For `ui/` dialog name, focus or announcement changes, update and run `node tests/standin_setup.test.cjs`; CI runs it via `ui::`. Check `ui/standin.js` form dialogs against `docs/ux-guidelines.md` and update `tests/dialogs.test.cjs` to pass `ux`. (evidence: #2604 ci-2 a05f2d289bf5, #3671 ci-1 f62db41956da)
- For parser header options, step kinds or description changes, update `ui/plan-text.js` with one short line each and run `cargo test --locked --lib plan::parsing::the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes`. (evidence: #2616 ci-1 6abf5d924db9)
- Meet every acceptance criterion in issue-closing PRs despite narrower reviews; include required drafter checks in `src/plan/conventions.rs` and test each named exception. (evidence: #2616 review-1 23f7c80f64c6)
- In `src/inbox/actions` and `src/ui/inbox.rs`, retain loaded handlers, allowlist, squads or catalog on read failure; show a redacted section error, not empty data. Permit fallback POST choices without the failed read. (evidence: #2696 review-1 aec288e16fc5, #2696 review-2 1b89f789b0d9)
- Base inbox Retry on recorded proposal state and digest, not HTTP success. Test failed Approve. Never retry completed, partial, uncertain or changed actions; explain and offer a safe next step. (evidence: #2696 review-1 aec288e16fc5)
- Atomically publish fake-tool locks and stale-lock breakers with owner via temp file then link/rename. Verify ownership before unlinking; delay publishers in tests to ensure two waiters can't proceed. (evidence: #2707 review-1 356f8d4b41a6, #2707 review-2 fcb622f8a918)
- Detect inbox reassignments from each item's revision history; test owner to other to owner and ordinary edits (`src/inbox/sources/azure.rs`). In `src/inbox/actions/rule_of_two.rs`, count Plan as externally mutating unless enforced internal-only. (evidence: #2703 review-1 e73e5f57cdea, #2703 review-2 dd92e8e684db)
- In `src/hooks_check.rs`, run repository tools only with network and non-scratch writes blocked; report and refuse unenforceable runs, but allow detection-only work. Reject or rewrite changed paths starting with `-` before tool argv; test a harmless option-like path. (evidence: #2705 review-1 fd85f0696796, #2705 review-2 0c31e556a1e7)
- When a scanner or review finds a security gap, fix the runtime code; don't weaken docs or evidence claims. (evidence: #2705 review-2 0c31e556a1e7)
- In `src/fix_main`, prefer small uploaded failure summaries; full CI archives can exceed 100 MiB. Bound downloads and test an oversized report. In `src/fix_main.rs` repository-text tests, normalize line endings or match single lines for Windows. (evidence: #2708 review-1 bd533a0eaf85, #3360 ci-1 73adc8e7faae)
- Give work-starting UI POSTs a stable idempotency identifier per pending attempt; renew on input change so lost replies can't duplicate work. (evidence: #2737 review-1 362786a3703e)
- Set `irreversible: true` for confirmations notifying others or acting on GitHub (UX rule 8). For Cancel-first dialogs, change `tests/*.cjs` focus checks from `#confirm-ok` to `#confirm-cancel` and run affected `ui::` tests by name. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391, #2836 review-2 232705742d78)
- Show hosts on all untrusted links in `ui/markdown.js`, including `mdLink` and `chatRefs` issue/PR refs via `mdRefs`; test both and preserve trusted rendering. For rendering changes, update Node assertions such as `tests/inbox_back.test.cjs` and run their `ui::` tests. (evidence: #2738 review-1 cf46291ca185, #2738 ci-1 19581bbaee29)
- In `src/outbound.rs`, match host rendering: append ` (host)` to `<a href>` text differing from its address, treat `<image>` as `<img>`, strip blockquote `>` before parsing HTML and catch Azure Repos `![alt](url =WxH)` even with empty alt. Test inline and block HTML. (evidence: #2791 review-1 81fad43f40b5)
- For `ui/standin.js` changes, update `tests/standin.test.cjs` and run affected `tests/ui.rs` wrappers (`answer`, `messages`, `reading`, `compose`); Node needs section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- Apply UI replies only to the state acted on. In `ui/standin.js`, change selection or focus after awaiting only if the entry remains selected. In `ui/app/` POST handlers, focus the card with `tabindex="-1"` if rerendering removes its focused button. (evidence: #2794 review-1 3540996ab28c, #3350 review-1 2ad1403ff463)
- Merge stand-in replies like `ui/standin.js`'s `standinLogReplace`: clear omitted optional `Entry` fields like `mark`, retaining absent queue-only fields like `no_draft`. (evidence: #2794 review-1 3540996ab28c)
- In `src/workiq/stdio.rs`, share one setup-to-response deadline. Kill and await CLI exit on write timeout; drop only the waiter on response timeout (`stop_if_hung` requires no waiters). Cancel queued writes without partial lines. (evidence: #2793 review-1 01c95ca9e12d)
- For peer tool summaries, clear lists with any unknown (`Other`) value, including sources in `src/tool_progress.rs`. Update `tests/chat_workiq.test.cjs` and `tests/ui.rs`; run `ui::a_peers_tool_summary_shows_live_in_the_asking_chat_and_goes_with_its_turn`. (evidence: #2793 review-1 01c95ca9e12d, #2793 ci-1 9a1947745f48)
- In `src/github_events.rs`, match numbered PR deliveries only by number; use head/branch fallback only for unnumbered events. When lengthening polling, keep the first short `pulls.poll()` read and add cache-invalidating wakes for every input. (evidence: #2801 review-1 c29d02ab2569)
- Match PR conditions on `proofkin/queue/**` pushes for merge-required `windows.yml` jobs. Keep `ci.yml`'s `windows` call PR-only to avoid mutual cancellation. (evidence: #2811 review-1 860430128066)
- In `src/agent/delegation.rs`, select only peers advertising `LlmTask`; `send_task_with` rejects others. Persist restartable delegated task IDs before sending and resend identical requests on recovery; `begin_serving` replays cached results only on full matches. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- Compare snapshot processes by PID, start time and Windows parent via `identity()` in `src/agent/workspace.rs` and `tests/agents.rs`; Windows immediately reuses PIDs. (evidence: #2837 ci-1 61e148cd4f79)
- Break multi-repo tracker rank ties by creation time before issue number, including nested rows in `ui/app/60-workiq.js`, `ui/plan-tree.js` and `src/tracker/suggest.rs`. Match server patterns and length limits when `ui/app/` parses or prefills squad, peer or `squad:folder` targets. (evidence: #2836 review-1 59a9f9ebbc5c)
- Clear terminal fields like `finished_ms` and `output` when failed or skipped steps return to Waiting. Acknowledge runner actions only after recheck and save; close requests atomically when scheduling ends and return 409 with a reason for runnerless checkpoints in `src/ui/queued_resume.rs`. (evidence: #3350 review-1 2ad1403ff463)
- When compressing strong-ETag responses in `src/ui/compress.rs`, use weak or encoding-specific tags, update conditional matching and retain `Vary: Accept-Encoding` on 304s. (evidence: #3349 review-1 0c2a932ba449)
- Defer head scripts using `document.body` in `e2e/tests/self-test.spec.mjs` fixtures to prevent UX failures. (evidence: #3349 review-1 0c2a932ba449)
- For inbox script loading or execution changes, update `tests/inbox-page.test.cjs` and run `ui::the_inbox_setup_controls_work_on_the_whole_page_with_its_scripts_in_order`. (evidence: #3349 ci-1 a071c35888db)
- In `src/hook_setup.rs`, restore all reachable base files before hooks, including wrappers, `VAR=1 sh x.sh` prefixes, TOML/JSON/JSONC lefthook files and base-tree globbed `extends`. Fail closed on unresolved dependencies. (evidence: #3352 review-1 8bddd477da3a)
- After hooks in `src/hooks_check.rs`, run Git in the sandbox or rebuild trusted metadata before host Git touches scratch. Keep the empty hooks directory read-only. Hide daemon sockets and resolved target folders, including Nix, Guix and Docker Desktop WSL. (evidence: #3352 review-1 8bddd477da3a, #3428 review-1 ce1b05c6eb3e)
- Prepend fake-tool directories to `PATH` in tests; replacing it breaks Unix scripts needing tools like `cat`. (evidence: #3352 review-1 8bddd477da3a)
- In `e2e/perf/measure.mjs`, keep timings unavailable through aggregation when renderer metadata or known task slices are missing; zero bypasses `judge()`. Show the full uncapped heaviest stack path in reports and missed-budget details. (evidence: #3361 review-1 db8169ee48c1)
- Before `e2e/perf` load measurements, open the intended seed and assert its ID and size; other `startAgent()` sessions can become default. (evidence: #3361 review-1 db8169ee48c1)
- Read UI run counts and summaries from `src/runs/index.rs`'s in-memory index, not `RunRecord::list`, which parses every `run.json`. In `src/ui/runs.rs`, read checkpoints before the index or retry on version changes; test finishing-run handoff. (evidence: #3356 review-1 d7903fee746c, #3435 review-1 5aabb3212b6c)
- For background-cached APIs, return every field initially with defaults and `state_at_ms: null`. Bound refresh waits and return the current snapshot. (evidence: #3356 review-2 9286cd4dd281)
- In `tests/ui.rs` and `src/evidence.rs` tests, allow generous response and background-startup waits for busy Windows workers. For immediate responses, you can instead verify saved state returns before refresh completes; avoid tight wall-clock assertions. (evidence: #3356 check-1 c0b82ae0cc09, #3431 check-1 4bdcb151384a)
- In `src/fix_main.rs`, check every attempt's job outcomes and timeout annotations before a timeout-only `GithubFailure` verdict. No failed tests isn't proof; exclude human cancels. (evidence: #3360 review-1 fc845c56d629)
- In `scripts/ci_cancelled.py`, read all annotation pages; only `BlobNotFound`, 404 or 410 mean missing logs. Raise other errors. Judge cancellations per job in `windows.yml` and `ux.yml`; `always()` aggregates can fail on cancelled parts. (evidence: #3360 review-1 fc845c56d629)
- Scope checks in `src/check_scope.rs` with `git diff --name-only --no-renames`; rename detection hides deleted paths. (evidence: #3354 review-1 62e62058bc2d)
- For step-option changes in `ui/plan-text.js` or `ui/plan-suggest.js`, update `tests/plan_suggest.test.cjs` and run `ui::ctrl_space_opens_the_plan_suggestions_at_the_caret`. (evidence: #3354 ci-1 d0386701765c)
- In `ui/app.css` scrolling flex columns like `.chat-list`, pair `min-height` with `flex: none` or `flex-shrink: 0`. Don't clip composer errors or `.develop-status`; uncap `.image-attach` while `.attach-pick` is open; raise the composer's cap. Test `scrollHeight <= clientHeight`, not `toBeInViewport`. (evidence: #3355 review-2 fc2f2243cf6e, #3991 review-1 db1a2dff540e)
- In `src/inbox/actions`, treat missing handlers as inactive; refuse draft sign-off and sending so practice drafts never go live. For refusal changes, update and run affected `tests/inbox.rs` draft sign-off API tests by name; they compare exact replies. (evidence: #3355 review-1 be4d7ad99e1f, #3355 ci-2 0f263b1cb808)
- Bind protected-file approval in `src/plan/owner_merge.rs` to the whole patch hash, or hash head, base branch and base commit without a patch. In `src/plan/controls.rs`, deduplicate approvals by all three plus hash so newer confirmations replace stale ones. (evidence: #3353 review-1 178b103a9f5c, #3432 review-1 39f7ec033e28)
- Reload the profile for `src/ui/` owner checks; use the current GitHub account, not the startup copy. (evidence: #3353 review-1 178b103a9f5c)
- For `tests/app-loader.cjs` changes, add focused `tests/app-loader.test.cjs` cases using bare `loadApp({})`, including a test-owned redeclaration. (evidence: #3426 review-1 bf4e32f14c1d)
- Compile Linux-only `os: unix` tests under `#[cfg(unix)]` and skip at runtime elsewhere; `scripts/evidence.py` expects them on non-Windows runs. Give `.github/workflows/ci.yml` Bubblewrap, writable runtime folders and listeners for sandbox tests; permit skips only locally. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/llm/policy.rs` and doctor checks, canonicalize full program paths before checking parent grants and home paths before granting; never strip `..` textually or rely on `symlink_metadata`. In `check_command`, preserve quoted arguments; test a home with spaces. (evidence: #3429 review-1 689c24c358c9)
- In `src/plan/merges.rs`, recheck `has_turn`, `unless_stopped` and `may_merge` after awaits, immediately before merging. Periodically recheck GitHub-dependent holds even at unchanged heads; keep failed writes like `unresolve_thread` retryable, never reported as success. (evidence: #3427 review-1 e0b09b173dad)
- Trust hidden Proofkin markers in GitHub comments only from repo writers verified by `Author::counts` or `collaborator_can_write`; anyone can copy markers. (evidence: #3427 review-2 44d1feeef2b2)
- In `src/agent/pull_rounds.rs`, when a review round defers check timeouts, apply it on every rerun path (`merge_base_before_push` into `check_clean_merge`, the built-in `deps` early return); keep CI-fix rounds strict and report the warning. (evidence: #3431 review-1 63d9b5655176)
- Parse `run_check_command` timeout output before warning; earlier Cargo test failures must still fail the round. Test this. (evidence: #3431 review-1 63d9b5655176)
- Lock factory agent deletes and moves in `src/factory/store.rs` with the same per-agent lock as release and draft writes. Update `docs/agent-factory/spec/openapi.json`, including `required`, for every newly accepted API request shape. (evidence: #3430 review-1 d893c2f01b22)
- Start housekeeping from normal owner startup, not just `ui::start` in `src/main/agent.rs`; support profiles without `--ui` and signal deletions durably to pages. (evidence: #3430 review-1 d893c2f01b22)
- In `src/tracker/api.rs`, classify blank successful `gh` bodies as unreadable JSON so merges retry; test empty and truncated replies. In `src/plan/merges.rs`, keep PRs queued and report a GitHub wait after those retries expire, not `Waiting::Person`. (evidence: #3433 review-1 1bc22d4cf129)
- For base-dependent PR checks in `src/github/pull_requests.rs`, pin head, base branch and base commit around `/pulls/{number}/files` reads and compare `baseRefChanges`; compare API caps at 300 files. (evidence: #3432 review-1 39f7ec033e28)
- For merge queue or owner-merge changes in `src/plan/merges.rs`, run `cargo test --locked --test pull_reviews a_pull_request_its_owner_merged_while_the_boss_checks_it_leaves_no_note`. (evidence: #3432 ci-1 a7bd359b7000)
- In `ui/app/10-core.js` and `src/ui/versioned.rs`, accept only newer responses and deltas matching cache `since`. Keep versions monotonic across restarts; retry failed event reads with bounded backoff. (evidence: #3434 review-1 7a7e5723e863)
- Check all automatic loads, including `ui/app/70-live.js` events and `loadState`, before documenting card reads in `docs/web-ui.md`. (evidence: #3434 review-2 315ce5acc16d)
- Before acting on PR failures, verify `ci_started` and no running non-Proofkin checks; `ci_state` can fail mid-run or look settled with empty or Proofkin-only rollups. (evidence: #3494 review-1 7bb4055d86cb)
- Reserve each repository before spawning timer-driven work in `src/ui/repo_lessons.rs`; release afterward to prevent tasks queuing behind `TENDING`. (evidence: #3494 review-1 7bb4055d86cb)
- Check handover support before cancelling a PR round to move its step; `carry_round` supports only review and CI-fix. Call `start_log` with the round name for slots without model attempts, including `update_pull_branch`, so `PullSeen::saw` gets `progress.log.round`. (evidence: #3493 review-1 3d4883acb079)
- Retry recovery of unreadable persisted attempt counts in `src/agent/ci_start.rs`; never assume zero. Allow only explicit owner requests meanwhile. (evidence: #3493 review-1 3d4883acb079)
- In `src/ui/pages.rs`, restart pagination if the cursor anchor disappears; allow repeats rather than guessing. In `ui/inbox.js`, send find and filter chips on every paged or summary request and reset the cursor when they change. (evidence: #3492 review-1 756778752583, #3504 review-2 275989d31253, #3504 review-3 3334f300d015)
- Check collection versions before merging pages in `ui/inbox.js` or `ui/standin.js`; retry stale pages. Recheck after single-item inbox GETs and discard replies if a live delta removed the item meanwhile. (evidence: #3504 review-1 e8bf5560fe77, #3559 review-1 868a45554818)
- Don't rely solely on inbox `revision` for detail freshness; `record_triage`, `retriage_at` and `grade_with` can change fields without incrementing it. (evidence: #3504 review-1 e8bf5560fe77)
- Avoid `CARGO_BUILD_JOBS: "1"` in `.github/workflows/ci.yml`; serial codegen and linking of 43 test binaries slows the four-core runner. (evidence: #3525 review-1 d2f241d29084)
- Keep `failure`, `waits`, `model`, `effort`, `not_affected` and short failed/cancelled `reason` in `src/ui/live.rs` plan summaries. Omit `output`; views use `GET /api/tasks/{id}`. (evidence: #3524 review-1 54fae2bccb40, #3524 review-2 fee84d042670)
- Audit whole-list consumers when paginating UI lists, including `stepRetryChoice` in `ui/app/25-first-steps.js` and `runStatsSaved` in `ui/app/30-squads.js`. (evidence: #3524 review-1 54fae2bccb40)
- For step-card changes, update `tests/step_activity.test.cjs` and `tests/develop.test.cjs`; run `ui::the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff`. (evidence: #3524 ci-1 335dbec7ed47)
- Reload Settings reads when inputs change, including `inbox-repos` on `repo-accounts`. Recheck branch status on timers or reconnect, not just `/api/github` changes. In `ui/app/35-plan-settings.js`, overlay only saves from the current load attempt. (evidence: #3544 review-1 c3dfecd04ac2)
- For changes near `github = answer;` or `renderDepsRepos()` in `ui/app/55-github.js`, update `tests/settings.test.cjs`'s regex and run `ui::the_merging_card_turns_taking_over_dependency_bot_pull_requests_on_per_repository`. (evidence: #3544 ci-1 c7e21b33735a)
- For first-view changes, update `tests/load-budget.test.cjs` for API loads at both scales, or `tests/perf-page.cjs` and `tests/inbox-rows.test.cjs` for rendering. Run `cargo test --locked --test ui the_first_view_keeps_its` for the load and element budgets. (evidence: #3545 ci-2 53123d4c9b35, #3993 ci-2 0576bce239f4)
- Before deleting inbox requests, stop or await work by request ID across all answers and revisions, including model-waiting handlers without saved runs. (evidence: #3545 review-1 0297af915618)
- In `ui/inbox.js`, batch bulk calls at `MAX_BULK` (1,000) or fewer and retain failed IDs for retry, including Undo after Delete all. After actions, remove rows excluded by the active filter and refresh its total without scanning every page. (evidence: #3545 review-1 0297af915618, #3559 review-1 868a45554818)
- Enforce strict Node timing budgets only with `PROOFKIN_STRICT_LOAD_BUDGET`, as in the release-build `latency` job (`tests/task-rows.test.cjs`). (evidence: #3560 ci-1 9516dcfdb982, #3560 review-4 885bfaec9888)
- In `src/schedule.rs`, persist the running marker before starting or fail the start. Retain the checkpoint link until the schedule records the result. (evidence: #3789 review-2 ec7a6c3f7f35)
- In `ui/inbox.js`, render closed `<details>` groups on opening `toggle`, one page at a time. Derive IDs, counts and find matches from request data, not mounted rows. Give test stubs like `inboxFindOnPage` all called methods, including `refresh()`. (evidence: #3560 review-3 98ed846b280b, #3560 review-4 885bfaec9888)
- In `src/factory/`, reserve before reading a work snapshot or validate it under the reservation lock; release on failure. Every draft writer, including `update_state` and `save_draft`, must check and take required reservations atomically with commit under one lock. (evidence: #3598 review-1 b2d3d2d4aec3)
- Finalize every background task in `src/ui/factory.rs`, including save errors, `runner::fail` errors and orphan cancels: clear persisted markers and publish terminal events. Retry lock timeouts without losing results. (evidence: #3598 review-1 b2d3d2d4aec3)
- Track all fields, including selects and checkboxes, in `ui/app/10-core.js` unsaved-edit guards. Clear tracking on programmatic resets like `ui/tools.js`'s `endSkillEdit`; allow opt-outs such as the lessons-repair worker picker. (evidence: #3599 review-1 7813a145b682)
- For `ui/app/` confirm or dialog-guard changes, update `tests/signoff_changes.test.cjs` and run `cargo test --locked --test ui the_signoff_card_lists_work_and_renders_the_patch_as_text`. (evidence: #3599 ci-1 62a118a0a4ca)
- Ground stand-in answers only in owner sources; asker attachments only explain questions: take a message if only an attachment answers (`docs/trust.md`). Test `src/standin/responding.rs`: in `StayQuiet` places, off-topic questions without owner mention get no reply even if attachments name a topic. (evidence: #3597 review-1 7bc35b2f73a1, #3597 review-2 1dfa19bd0ebe)
- In `src/attachments/m365.rs`, match `src/workiq/content.rs`: null or empty `sensitivityLabel` means `unlabeled`; only missing means refused `unknown`. Test both with `unlabeled` allowed. (evidence: #3597 review-2 1dfa19bd0ebe)
- When tightening `release::load` in `src/factory/release.rs`, keep old records visible via `catalog::to_evaluate` and `catalog::pending` for full re-evaluation and replacement; `answer` must refuse approval and rejection. (evidence: #3651 review-1 a8090564b310)
- In `src/standin/missing.rs`, never hide Add a topic or its links solely on `possible_never` guesses. Test ordinary questions containing synonym matches such as raise, private, secret and credential. (evidence: #3649 review-1 26125f653d42)
- Check metadata before reading checkout files on every step, including `.proofkin/skills/` in `src/repository_skills.rs`. Reject sizes over twice the limit immediately; CRLF at most doubles size. (evidence: #3672 review-1 350b914e3078)
- For idle, live-change or reconnect reads, update `tests/live_volume.test.cjs` and run `cargo test --locked --test ui an_idle_page_reads_no_collection_and_a_change_or_reconnect_reads_only_what_changed`. (evidence: #3671 ci-2 b5a364683f9f)
- In `src/pulls/ci/comments.rs`, preserve writer restrictions across all later PR CI-fix rounds regardless of failed-head commit time. Only 'wait for main' may expire when taking newer main. (evidence: #3673 review-1 6e151d091ff6)
- In `src/pulls/ci.rs`, treat unparsed failures like TAP `not ok` as unknown against main; normalize Cargo and `TEST FAILED lib::...` names and test both orders. Give a job's own `timeout-minutes` one free rerun, then blame the change and send its log to CI fix. (evidence: #3673 review-2 14ade52c8c44, #3968 review-1 5b11588eb318)
- Keep polling PR heads waiting for main and allow base updates after model rounds run out. Check `can_fix_ci` callers in `src/agent/pull_requests.rs` so held retries run when main recovers. (evidence: #3673 review-2 14ade52c8c44)
- Record a chat-memory rebuild generation and reject older receipt lookups. `src/chats/memory/update.rs` rebuilds missing or corrupt memory from `Memory::default()`, reusing item names like `i1`. (evidence: #3963 review-1 52838a4f1a6c)
- For `ui/app/` chat links citing answers, find the question, loading earlier history before focusing; test a page split between them. Judge panel openness by visibility, not loaded data, so pending reads don't clear panels or highlights (`ui/app/23-chat-memory.js`). (evidence: #3963 review-1 52838a4f1a6c)
- Install checkpoint persistence via `RunPauses::set_keep` before `spawn_plan` exposes controls in `src/plan/controls.rs`, or reject wait changes until ready so accepted releases survive restart. (evidence: #3967 review-1 a2233de72a74)
- In `src/ui/plan_controls.rs`, checkpoint wait transitions with ordered audit events, replay unpublished ones on restart and append under `starting`. Keep saved-run disk reads outside that global lock: validate, lock, re-fetch the running control, recheck dependencies. (evidence: #3967 review-1 a2233de72a74)
- In `src/fix_main/placing.rs`, check step-target peers against effective settings, including plan and agent model defaults; preserve plan text. Place predecessors first or reconcile in a second pass, since text order can't reliably separate reviewers from authors. (evidence: #3969 review-1 92ee3b2a599b)
- Ignore temporary load when choosing lasting placement fallbacks; let runtime wait for capacity. Skip paused peers and exclude kept-off members from `src/plan/placement.rs` draining alternatives. (evidence: #3969 review-1 92ee3b2a599b)
- For drafted step timeout changes, including conventions and fan-in, run `cargo test --locked --lib plan_draft::tests::a_drafted_fan_in_step_gets_the_conventions_timeout`; it checks exact timeouts. (evidence: #3940 ci-1 aa919874180c)
- In `src/runs.rs`, keep claims `Pending` while ship steps await CI after opening-check timeouts; never prove them on step failure or unmerged closure. Identify claims by shipped test coverage, not check names. (evidence: #3971 review-1 2f9d21eba7c3)
- Save PR opening results such as `open_on_latest_base` timeouts in `src/agent/pull_requests.rs`'s PR update record. Restore on worker restart, which skips opening; add a restart regression test. (evidence: #3971 review-1 2f9d21eba7c3)
- In `ui/plan-graph.js`, pass `t.progress.opening_warning` through `fromTasks` as `openingWarning` to live card lines. Don't render deduplication-only `t.note`. Test in `tests/plan_graph.test.cjs`. (evidence: #3971 review-1 2f9d21eba7c3)
- Load Windows system DLLs like `icu.dll` dynamically, returning `None` if absent; static `#[link]` prevents startup. Don't infer IANA names from `TZ` syntax alone; POSIX rules like `UTC-2` invert offsets. (evidence: #3993 review-1 b8788d961309)
- Downgrade scheduling errors only for uncertainty caused by eligible offline allowlisted peers: branch routes in `src/plan/checking.rs` and `tracker_repo_unknown` in `src/ui/ops.rs`'s `warn_of_unknown_repos`. (evidence: #3993 review-1 b8788d961309)
- In Playwright layout checks like `tests/composer_modes_layout.test.cjs`, take all compared measurements in one `evaluate`; live updates move elements between `boundingBox()` calls. `tests/composer_layout.test.cjs` needs Playwright in `e2e/`. (evidence: #3991 ci-3 f8db6ef1b519)
- In `src/pulls/ci.rs`, match PR failures to main's by whole normalized diagnostic blocks, as an order-independent multiset with duplicate counts. `GATE FAILED` and `##[error]<job> ended: failure` aren't specific errors; main's same run must fail every `blamed_jobs` job identically. (evidence: #3994 review-1 ee047baf3793, #3994 review-2 28e9ea245e8f)
- For stalled PRs in `src/agent/pull_requests.rs`, don't record `retry.compared` while main's latest push has unfinished runs (`MainFailures::pending()`), even with an open P0. Read each job log once per look (`StalledCi::compare`), not via blocking `ci_log`. (evidence: #3994 review-2 28e9ea245e8f)
- In `src/fix_main/revert.rs`, treat a fix as active if any run for its issue is unfinished, including stopped replacements and `auto-resume.pending`, or has an open or merged PR. Verdicts offering alternative PRs or conflicting lines are inconclusive; ignore PRs only in explanations. (evidence: #4014 review-1 3606ca702ab0, #4014 review-2 5f58b223acb1)
- In `src/ui/fix_main.rs`'s `fix_progress`, count review, `approve`, PR or ship steps as shipping if running, in a review round, with an open or merged PR, or `waiting` with all `after` steps finished. (evidence: #4014 review-2 5f58b223acb1)
- For new signed-evidence fields (`CheckResult` in `src/evidence.rs`), clear measurements in `drop_measurements` or send only to peers whose release knows them; older verifiers re-sign different bytes. `skip_serializing_if` isn't enough. (evidence: #4015 review-2 5cdc37c76910)
- Run checkout toolchain probes (`cargo clippy -V`, `rustc -V`) in the caller's sandbox, or use trusted binaries without checkout config; Cargo aliases and `rust-toolchain.toml` `path` can run repository code. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- In `Selection::of` (`src/toolchain.rs`) and `selected` (`src/pulls/ci/rust.rs`), parse each `&&` part separately: `cargo fmt` keeps its `+toolchain`, compiling parts get CI's release. Treat wrappers and conflicting selectors as unmeasured; find Clippy by command. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- In `src/backlog/`, save issue-text drafts only via `save_draft`, which keeps approval only if the tracker account or writers wrote the whole issue. Reread the issue before starting; public issue text is untrusted. (evidence: #4016 review-1 a4b304143ffe)
- In `src/backlog.rs`, count every folded issue toward set size, including retried failures and those running in outside plans. Resolve bare issue numbers (`src/backlog/follow.rs`) with the run's work-repository tracker mapping, not the profile default. (evidence: #4016 review-2 50c2c886fb19)
- In `src/pulls/reviews.rs`, make boss merge checks and worker rounds accept the same verified replies and resolvers using the step's identity. With separate accounts, test the boss checking first after upholding a decline. (evidence: #4020 review-1 31d13e1d19bc)
- In `src/pulls/reviews.rs`, compare resolver and step logins before crediting the step's account; the boss may resolve after upholding a decline. Keep verified reopening notices until a later verified marked answer, not just any reply. (evidence: #4020 review-1 31d13e1d19bc)
- Record denied writes, not reads: `bridge/index.mjs` uses `refused_writes` for Edit/Write paths and `refused_commands` for Bash; `src/llm/copilot/permissions.rs` uses `Workspace::denied_command`. Return both lists on errors too. (evidence: #4018 review-1 b527ff2e80fa)
- In `src/agent/pull_rounds.rs`, check every refusal against every answer, including `Fixed`; never resolve threads with remaining refusals. If a refusal's thread is unclear, leave threads open and report every blocked file and rule. (evidence: #4018 review-1 b527ff2e80fa, #4018 review-2 434524bb0bc4)
- When changing `round_files`, list each `.proofkin/` file once, including a lessons PR's file. Run `cargo test --locked --test pull_reviews a_lessons_repair_round_that_changes_a_check_is_refused_unpushed_and_unanswered`. (evidence: #4018 ci-1 9d2884b81bc2)
- When `src/ui/develop/routes.rs` or `ui/develop.js` infers `run_plan_after` outcomes from history, treat truncated or unknown results as possible starts or keeps, not failures. (evidence: #4045 review-1 226ecca3eccd, #4045 review-2 d0d7fedb8b33)
- When `ui/develop.js` refreshes a held message page, handle no overlap (20+ new messages). Keep expanded items open and update targets from data such as `earlier_tasks`, checking identity and cursor. (evidence: #4045 review-3 cf45b46234ef)
- Show writes in the next cached read (`src/ui/live.rs`, `src/ui/cached.rs`): await the change's refresh (`read_current`) and stamp files for eventless edits such as CLI trust-list or knowledge changes. (evidence: #3992 ci-1 497cb21183d0, #3992 review-3 bb78c1b8e279)
- In `src/ui.rs` startup, store `shared.port` before `tunnel::resume`; port 0 mismatches the saved Dev Tunnel and stops remote access hosting after restarts. (evidence: #3992 review-2 11567dc15fec)
- Hold shared `ui/app/` page state in a `function` like `70-live.js`'s `live()`, not a top-level `let`; `tests/app-loader.cjs` runs only function declarations. Run `cargo test --locked --test ui a_burst_of_live_events_redraws_each_affected_pane_once`. (evidence: #3992 ci-2 766ae58bafb0)
- When rebuilding checkpoint step cards in `src/ui/plan_runs.rs`, add all missing siblings before finished states, since `add_task` prunes. Restore every field, including `issue` and `plan_issue` from `progress.tracked`; restarts skip `show_tracked`. (evidence: #4053 review-1 26e49c9a9698)
- In `ui/app/40-schedules.js`, show successful save or action replies at once, merged around later changes, even if a later read drew first. Run `cargo test --locked --test ui live_schedule_reads_coalesce_and_late_replies_preserve_pauses_and_finished_runs`. (evidence: #4053 review-2 f9031fbd60b6)
- If `perf`'s cold-load budget misses after `ui/app/` changes, compare main's recent runs on the same fixture first; 10x `GET /api/state` varies about 53-132 ms (#4152), so its budget only warns (`fixture_modes` in `e2e/perf/budgets.json`). (evidence: #4054 ci-1 e481208eca82, #4054 review-2 97726a8a203e)
- In `ui/app/40-schedules.js`, later-started requests aren't newer: replies fill only parts (`scheduleParts()`) unchanged on screen meanwhile (`mergeSchedule`). Reads with a follow-up due may skip drawing, never twice running. Keep the reply's `time_zone.offsets` for its rows. (evidence: #4054 review-1 6b19f8ab175c, #4054 review-3 66d675d2f57d)
- In `e2e/perf/report.mjs`, apply warn-only `fixture_modes` only to slow timings. Missing, failed (`e.failure`) or pending (`e.pending_ms`) answers must fail `perf`; test each. (evidence: #4162 review-1 89900f9f8384)
- If lead guidance (`skills/lead.md`, `docs/lead-sessions.md`, `src/ui/develop/tools.rs`) requires an explanation in an approval turn, pass it as a request argument like `run_plan`'s `note` (`Approval.why`); `Message::asking` shows only the change summary. (evidence: #4160 review-1 aa747c130787)
- Show `Conventions::parse`'s `skipped` bad keys in every reader, not only `Err`, including `src/pulls/round_model.rs` and `src/ui.rs`'s `plan_conventions`, which feeds Settings and Get started. (evidence: #4158 review-1 7ff585fb92c8)
- When caching a listing by file stamps in `src/ui/playbooks.rs`, stamp every file it reads, including the active factory release's manifest and files. Don't rely on equal `(modified, len)` alone in a cache that never expires: a same-size edit within one mtime tick stays stale. (evidence: #4151 review-1 94588ace6bac, #4151 review-2 d26708488b5d)
- In `ui/app/`, before a read the owner triggers, such as reloading Skills after a save, remove its entry from `currentLoad().reads`. Otherwise `api()` reuses the old reply while the first page load is still running. Test this by opening the screen while a load is still running. (evidence: #4151 review-1 94588ace6bac)
- When you change the reads that `ui/app/` scripts such as `70-live.js` or `50-health.js` make on page load or on live events, run `cargo test --locked --test ui the_page_loads_its_panels_only_once_signed_in`. (evidence: #4151 ci-1 18d6e10f27e8)
- In `ui/start.js`, a live update can call `startRender()` and replace Get started's nodes while a request or dialog is open. After any await, write to the current nodes, not saved ones. When Connect closes and its opener is gone, move focus to the next step. (evidence: #4165 review-1 320588ac1ebd, #4165 review-3 cd0835c6f948)
- When `src/start.rs` checks a repository before Connect, match `repo_connect` exactly. Lowercase the host before comparing it with the profile's host. Find the saved account with Connect's exact `RepoRef` lookup so the warning names the account Connect will use. (evidence: #4165 review-2 6506d0de62a8, #4165 review-3 cd0835c6f948)
- In `ui/repo-connect.js`, a newer lookup (`seq`) discards the one still running. Before submitting, either wait for that lookup or pass on what it was given, such as the suggested `login`. Otherwise the form submits a different account from the one it suggested. (evidence: #4165 review-1 320588ac1ebd)
- In `src/plan_draft/maps.rs`, quote and escape every mapped path or folded-folder name that has a control character, a `hidden::is_format` character, a backslash, a double quote or trailing whitespace before wrapping. (evidence: #4164 review-1 3ef41a90584d, #4164 review-3 e8e92ffb2e46, #4164 review-4 8c828ff37739)
- Limit the total size of the repository maps included in a drafting prompt, not just the entries per repository. Keep leaving out repositories outside the requested project. Each retry sends the base prompt again. (evidence: #4164 review-2 09cd566847b2)
- When folding large folders in drafting maps, still list paths that the goal or issue names and that are tracked at the drafted commit, even inside folded folders. Steps can then name files like `evidence/claims/*.json` without allowing untracked or guessed paths. (evidence: #4164 review-2 09cd566847b2, #4164 review-4 8c828ff37739)
- Put each new claim in a new `evidence/claims/<issue>-<name>.json` file named for your own issue. In another issue's claims file, such as `evidence/claims/1399-plan-timeline.json`, only update the claims already there, so parallel changes don't conflict. (evidence: #4159 review-1 5800984c2032)
- When changing how a plan's card in Tasks shows its title or priority, update `tests/plan_priority.test.cjs` and run `cargo test --locked --test ui a_plans_card_in_tasks_shows_its_priority_and_its_priority_menu_changes_it`. It checks that the card's title stays exactly as it was. (evidence: #4159 ci-1 70f40b74a641)
- When resuming a run through `resume::mark` in `src/resume.rs`, copy the earlier record's schedule name (`progress.schedule`) into the new run if it has none, so retries stay in the schedule's run filter. Don't copy the scheduler's launch link. (evidence: #4173 review-1 0ff708fda3ad)
- When moving focus after removing a card from a `ui/app/` pane with an active find, refresh the find first. Then pick the original position and the replacement among matching cards only, skipping `.pane-find-miss`. Fall back to the heading if none remain. (evidence: #4173 review-1 0ff708fda3ad)
- When a new history list replaces a single stored field, such as `recent_runs` for `last_run_id` in `src/schedule.rs`, move the old value (ID, start time, status) into the list before clearing it. Records saved before the upgrade load with an empty list. (evidence: #4173 review-2 275755818b55)
- When a UI API request runs blocking work under a process-wide permit, as in `src/ui/runs.rs`, stop sending remaining work once the client disconnects. Hold the permit until running workers finish, so a reopened request or another run doesn't wait on abandoned checks. (evidence: #4166 review-1 6c7778f561c0)
- While a work-starting POST is in flight, as in `ui/resume.js`, disable all fieldsets and fields whose values it sends, including ones added by later replies. Re-enable them only after a failure, and only if the preview is still valid, so the visible choices match the sent request. (evidence: #4166 review-1 6c7778f561c0)
- When background checks finish and add controls to a dialog, as in `ui/resume.js`, announce completion in the live status region without moving focus. Don't just remove the pending status, or screen-reader users won't know new fields appeared. (evidence: #4166 review-1 6c7778f561c0)
- In `src/plan/escalation.rs`, build the escalation candidate from the prepared plan so it inherits the agent's MCP servers through `agent=`. Compare the resolved model and effort, including defaults and any effort suffix. Check the same effective settings that preparation and restart will run with. (evidence: #4169 review-1 f52b06bfaa72)
- When `src/plan/escalation.rs` looks for a member that offers the code model, count paused members and let placement wait for them. Move an unpinned fan-in to an eligible member rather than treating a same-peer pull-request branch as a strict pin. (evidence: #4169 review-1 f52b06bfaa72)
- Resolve a resume preview's current model (`src/resume.rs`) in the order `Plan::prepare` uses: the step's `model=`, then the plan's `model:`, then its agent's model, then the peer's default. Otherwise the model shown and the options offered differ from what runs. (evidence: #4169 review-3 1276dc2e0d22)
