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

- For PR/batch merge `gh`, round-count or person-wait text changes in `src/pulls.rs` or `src/agent/pull_requests.rs`, sync `tests/fixtures/pull_review_gh.cjs`; run affected `tests/pull_reviews.rs` tests by name. (evidence: #1719 check-1 29d8642942b0, #2579 ci-1 b58a8fb5a9f6)
- In `src/tracker`, block issue creation, start and continuation when existing-issue reads fail or are unknown. Omit maintainer-hidden comments (`isMinimized`, `minimizedReason`) from tasks. (evidence: #1801 review-1 f18c35e2f28c, #2546 review-1 fa68ed858fb2)
- In `tests/agents.rs`, assert only tested profile-store fields; background writes make whole-store comparisons flaky. (evidence: #1812 review-1 e91691c3f7f5)
- Pass `ux` for `ui/app.css` or `ui/app/` changes across screens, both themes and widths including 1024 px. Support screen-open calls on the seeded e2e agent or quietly handle missing features; error toasts fail. (evidence: #1837 ci-1 27d436d4263c, #1837 review-1 608e0020d21d)
- Rename display labels crate-wide, including `src/start.rs`, `src/main/` CLI hints, feeds, audits and cancellations. Preserve stored values like task via `Develop`. (evidence: #1876 review-1 fe221eeb4e16)
- For Azure Repos `az` changes, sync `tests/fixtures/azure_repos_az.cjs`, lock every call with `state.lock` and run affected `tests/azure_repos.rs` tests by name. (evidence: #1895 ci-1 4a99f0995c5a)
- For machine hours, cost checks, capacity proposals or upgrade notes, sync and run `tests/machine-charts.test.cjs` and `tests/capacity-proposal.test.cjs` with `node`. (evidence: #1907 ci-1 e1b9a5acf690)
- Protect `.proofkin/**` and similar paths by actual PR/step changes, not plan, review or resume text (`src/ui/develop/never.rs`). (evidence: #1913 review-1 2bfd2e417e07)
- In `order_queue` (`src/agent/slots.rs`), prioritize only within a requester; keep cross-boss arrival order unless `proofkin agent limits --honor-priority all`. (evidence: #1912 review-1 c28f36702b3b)
- Neutralize mentions, links and Markdown in untrusted peer names and text in owner PRs, issues and comments, e.g. with inline code. (evidence: #1990 review-1 2bdcf4500857)
- In `src/plan/running.rs`, keep non-allowlisted pins failing as 'not connected' on reroute. Run `agents::plan_steps_after_a_failure_are_skipped`. (evidence: #2023 review-2 1b226d775329)
- In `src/plan/step_clock.rs`, bound paused states like merging separately; conflict resolution and Claude/Codex runs lack limits. In `absences::expected_ms`, cap only timeout-covered time. (evidence: #2023 review-1 9e6d9e8fc2c9, #2088 review-1 e4c1cb9af67d)
- In `src/presence.rs`, learn absences only during agent uptime; restart outages aren't watched time. (evidence: #2023 review-1 9e6d9e8fc2c9)
- Include all visible button text, badges and counts in `aria-label` or omit it (`ux` axe `label-content-name-mismatch`). (evidence: #2083 review-1 b9776810c182)
- Seed `/api/state` UX data in `e2e/agent/start.mjs` too; peers SSE replaces `state.squads`. After seed changes, check newly rendered UI. (evidence: #2083 review-1 b9776810c182, #2604 review-1 64c39efefda5)
- Use `limitedFetch` only for button-awaited `ui/app` requests, not all `api()` calls; busy `/api/state` and `/api/ops` can exceed 15 s. (evidence: #2090 review-1 8469fa5b5f27)
- List new owner-local stand-in files and retention in `docs/stand-in.md` under 'Kept, on the owner's machine only'; adjust 'Not kept'. (evidence: #2174 review-2 f800b62d2ff7)
- Cap background model frequency and cases. Stop Work IQ jobs before they consume the reserved daily `Purpose::StandIn` share. In `src/standin/going_live.rs`, let topic writes settle before rerunning. (evidence: #2174 review-1 13e7c9abed97, #2186 review-1 005ded2129d4)
- In `src/repo_connect.rs`, confirm displayed content or hash; commit only what the owner saw. Reject changed derived content or branch files. (evidence: #2173 review-1 030b5e332de2)
- Avoid rereading all turns on periodic `src/chats/memory/update.rs` rebuilds; prompt and judge costs grow quadratically. (evidence: #2198 review-1 a47a445426e2)
- Use the folder's `repo-accounts.json` account for all repo operations and policy from the work repo, not its tracker. For shared trackers use the triage-named work repo; skip ambiguous issues. (evidence: #2206 review-1 6d72f34c6b47, #2450 review-1 be7cf65b7cd8)
- In `src/agent/`, verify quota exemptions for follow-ups against peer-recorded branch or PR facts, never requester labels. (evidence: #2231 review-1 85cbf2a80266)
- Test reported-limit peer skips in `src/plan/` separately. Use unpredictable refusals like usage caps in `tests/ui.rs` and `tests/agents.rs`. (evidence: #2231 review-2 10df7a92980a)
- Guard all tracker writes by run repo, including `src/ui/checks.rs`; audit `tracker::open_for` callers. In `src/tracker/guard.rs`, block/defer writes on empty `work_repositories`; defaults may be public. (evidence: #2233 review-1 1fb2f4d6a3e4, #2233 review-2 4f76614b586e)
- In `src/agent/connections.rs`, reset drop/absence counts after a returning member holds the step and stays connected a while; isolated sleeps mustn't restart long steps. (evidence: #2301 review-1 ce6641e49f2d)
- On `src/work_dir.rs` profile moves, update copied share paths in `src/workers.rs`. In `src/machine_link.rs`, honor process `PROOFKIN_HOME` for WSL Windows-home lookup so tests avoid the real home. (evidence: #2399 review-1 7084370be751)
- Use Unicode-safe Windows registry APIs for `PATH` and other values; `reg.exe`/`reg add` corrupt non-ASCII round trips. (evidence: #2399 review-1 7084370be751)
- Use `crate::awake`, not `SystemTime`, for awake-limited `src/run_ledger.rs` and `src/run_bottlenecks.rs` segments; exclude sleep from waits and model time. (evidence: #2407 review-1 0df675388bb9)
- Back `evidence/claims/` and `docs/` selection claims with code and a test distinguishing candidate picks, or reword them. (evidence: #2407 review-1 0df675388bb9)
- In `src/plan/waits.rs`, ignore comparison paths like 'as X already does', including 'also' and plural 'do'. Run `cargo test --locked --lib plan::waits` after overlap changes. (evidence: #2440 check-1 47bcbc7d34ae, #2542 review-1 70dae533a894)
- Count all develop holds, including `src/ui/develop/holds.rs` merges, in `held()` (`src/develop.rs`); release on end, cancel, timeout, delete or auto-archive. Keep detached task abort handles; abort on delete. (evidence: #2436 review-1 17cbe1ca6e31)
- Check `Event::new` `MAX_DRAFTED_CHARS` for event-only model input; put content first or offer a full-read tool. (evidence: #2436 review-1 17cbe1ca6e31)
- Align `src/llm/policy.rs` with `bridge/index.mjs` `commandRefusal`. Check whole commands for home access via directory changes, relative paths, `%HOMEPATH%`, `GetFolderPath`, `~` and wildcards. (evidence: #2441 review-1 96342d01d49b)
- In `src/agent/tasks.rs`, name changed protected files and allow remaining retries. Exempt Git revision reads like `git show HEAD:.proofkin/x.md` and `:path` from `.proofkin` command blocks. (evidence: #2441 review-1 96342d01d49b)
- In `src/plan/fan_in.rs`, skip covered patches only atop the current shared predecessor. In `src/worktree.rs`, route `git apply --3way` deletions, renames and missing index paths to model conflicts, not failures. (evidence: #2461 review-1 6fa5f0ebe3ab)
- Edit full step lists like `apply=` or make them read-only in every UI editor, including `ui/plan-builder.js` and `ui/plan-designer.js` `setApply`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- For `src/inbox/actions/builtin.rs` handler changes, sync exact handler and triage-kind lists in `src/inbox/actions/tests/assigned_work.rs`; run tests by name. (evidence: #2453 ci-1 1958a16c8d83)
- In `src/inbox/actions`, redact all posted/saved model fields, including nested `at` and `..proposal`. Pass model text from untrusted items as data like `ItemText`, never owner instructions. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Charge daily caps like `max_reviews_per_day` before every model attempt, even failed or unparseable ones. In `src/inbox/actions/engine.rs`, record failed GitHub reads including 404/410 as failed runs and continue. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Persist empty run fields as `Some(empty)`, not legacy `None`, to avoid restored holds. Find holds by audit step and PR; only `merge=hold` sets the audit run field. Test real create/end/resume, pre-resume releases and chained resumes, not hand-set fields. (evidence: #2485 review-1 ac813387b61d)
- Fail Codex turns only on `turn.failed` in `bridge/index.mjs`; `error` can mean stream retry. (evidence: #2537 review-1 f9d18e7c0fa3)
- In `src/llm/timing.rs`, close Copilot tools on attempt return; end events may vanish. In `finish()`, keep pending retries, waits and rate-limit starts even without turns to count 429 time. (evidence: #2537 review-1 f9d18e7c0fa3)
- For `ui/app/` changes, sync and run Node tests `tests/develop.test.cjs`, `early_events.test.cjs`, `stream_delay.test.cjs`, `ui_reconnect.test.cjs` and `ui::a_sliced_app_js_function_calls_helpers_from_outside_its_slice`. (evidence: #2538 ci-1 50262277e23e, #3434 ci-1 5ced16fdb84c)
- After adding struct fields, complete all affected `src/` and `tests/*.rs` literals. Run `cargo clippy --all-targets` for E0063. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73, #2544 check-1 60e628de26be)
- Check each reviewer's latest review state for requested changes; `reviewDecision` may be null without required reviews. (evidence: #2538 review-1 6776d6971993)
- Guard all work sends to personal or unknown machines. Preserve work-folder labels through sign-offs and later steps; filter PR reviewers and approvers. (evidence: #2452 review-1 7d9d072d32be)
- Run `check_clone` even for repo connect's reading copy; `link_url_unchecked` bypasses it. Fail closed: token-connected repos may be work; `MdmUrl` or `WorkplaceMdmUrl` alone doesn't prove management. (evidence: #2452 review-1 7d9d072d32be)
- Match MCP reads and fakes to pinned fields: `@microsoft/devbox-mcp` start IDs use `name`, not `operationId`, in `src/devbox_wake.rs`. (evidence: #2541 review-1 1d04416e754f)
- Make `src/plan/routing.rs` `pick_peer` side effects opt-in for `squad_choice_with`; read-only image and task checks mustn't wake machines. (evidence: #2541 review-1 1d04416e754f)
- For image dialog or `guardDialog` changes, sync `tests/message_images.test.cjs` regex; run `ui::message_boxes_attach_images_and_show_the_images_sent_full_size`. (evidence: #2542 ci-1 7c743954755c)
- In `src/fix_main.rs` and `src/fix_main/revert.rs`, retry transient post-draft GitHub reads or retain drafts through `TICK`; avoid `failed()`'s 30-minute `RETRY_MS`. (evidence: #2542 review-1 70dae533a894)
- In `src/inbox/actions/follows/listen.rs`, stop the `gh webhook forward` tree via process group/job object and await exit before replacement; `kill_on_drop` leaves duplicate hooks. (evidence: #2539 review-1 3161de3ddf26, #2801 review-1 c29d02ab2569)
- Align `bridge/index.mjs` `CLOSING` and `src/boundary.rs` `CLOSING_TAG`. Escape and test partial `external_content` closers even without `>`. (evidence: #2539 review-1 3161de3ddf26, #2791 review-1 81fad43f40b5)
- In `src/plan_draft.rs`, add text before check-and-retry or recheck with parser trimming and limits. In `src/plan_draft/decisions.rs`, exempt owner-requested `// decision:` changes from dropped errors or support acceptance. (evidence: #2539 review-1 3161de3ddf26, #2789 review-1 b4fdc432aa50)
- Document visible changes in matching `docs/` pages; reserve `README.md` for new areas. Use merged PRs, not `CHANGELOG.md`, for releases. Cite every issue-named source beside multi-issue/PR rule headings. (evidence: #2546 review-1 fa68ed858fb2, #2800 review-1 45f77986a7ba)
- Read `cache_warnings()` and other Worktree warnings everywhere, including all `Worktree::for_pull_request` callers. (evidence: #2546 review-1 fa68ed858fb2)
- Keep `e2e/ux/pages.mjs` and `e2e/tests/` locators unique after `ui/app/` nesting. For `e2e/ux/rules.mjs` or message changes, sync `e2e/tests/self-test.spec.mjs` and `e2e/tests/dialog-contract.spec.mjs`. (evidence: #2581 ci-1 d99f310796d7, #2604 ci-1 1f1a1cfa0106)
- For dialog name, focus or announcement changes, update and run `node tests/standin_setup.test.cjs` (`ui::`). Check `ui/standin.js` forms against `docs/ux-guidelines.md`; sync `tests/dialogs.test.cjs` for `ux`. (evidence: #2604 ci-2 a05f2d289bf5, #3671 ci-1 f62db41956da)
- Sync parser header options, step kinds and descriptions to `ui/plan-text.js`, one short line each; run lib test `the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes`. (evidence: #2616 ci-1 6abf5d924db9)
- Meet all closing-issue criteria despite narrower reviews; add required drafter checks in `src/plan/conventions.rs` and test named exceptions. (evidence: #2616 review-1 23f7c80f64c6)
- In `src/inbox/actions` and `src/ui/inbox.rs`, retain loaded handlers, allowlist, squads and catalog on read failure. Show redacted section errors, not empty data; allow fallback POST choices independently. (evidence: #2696 review-1 aec288e16fc5, #2696 review-2 1b89f789b0d9)
- Gate inbox Retry on saved proposal state and digest, not HTTP success. Test failed Approve. Explain safe next steps instead of retrying completed, partial, uncertain or changed actions. (evidence: #2696 review-1 aec288e16fc5)
- Publish fake-tool locks and stale-lock breakers atomically with owner via temp file and link/rename. Verify owner before unlinking; delay publishers to test waiter exclusion. (evidence: #2707 review-1 356f8d4b41a6, #2707 review-2 fcb622f8a918)
- Detect Azure inbox reassignments from item revisions; test owner-other-owner and ordinary edits in `src/inbox/sources/azure.rs`. In `src/inbox/actions/rule_of_two.rs`, treat Plan as external mutation unless forced internal. (evidence: #2703 review-1 e73e5f57cdea, #2703 review-2 dd92e8e684db)
- In `src/hooks_check.rs`, block network and non-scratch writes for repo tools; report/refuse unenforceable runs except detection. Reject or rewrite changed paths starting with `-` before argv; test one. (evidence: #2705 review-1 fd85f0696796, #2705 review-2 0c31e556a1e7)
- Fix runtime security gaps found by scans or reviews; never weaken docs or evidence claims. (evidence: #2705 review-2 0c31e556a1e7)
- In `src/fix_main`, prefer small uploaded summaries to 100+ MiB archives; bound downloads and test oversized reports. In `src/fix_main.rs` repo-text tests, normalize line endings for Windows. (evidence: #2708 review-1 bd533a0eaf85, #3360 ci-1 73adc8e7faae)
- Give each pending work-starting UI POST a stable idempotency ID; renew on input change to prevent duplicates after lost replies. (evidence: #2737 review-1 362786a3703e)
- Set `irreversible: true` for GitHub actions or notifications (UX rule 8). For Cancel-first dialogs, expect focus on `#confirm-cancel` in `tests/*.cjs`; run affected `ui::` tests by name. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391, #2836 review-2 232705742d78)
- Show hosts on all untrusted `ui/markdown.js` links, keeping trusted rendering; test `mdLink` and `chatRefs` refs via `mdRefs`. Sync Node assertions like `tests/inbox_back.test.cjs` and run their `ui::` tests. (evidence: #2738 review-1 cf46291ca185, #2738 ci-1 19581bbaee29)
- In `src/outbound.rs`, append ` (host)` when `<a href>` text differs from its address. Treat `<image>` as `<img>`, strip blockquote `>` before HTML parsing and catch Azure `![alt](url =WxH)` even with empty alt. Test inline and block HTML. (evidence: #2791 review-1 81fad43f40b5)
- For `ui/standin.js`, sync `tests/standin.test.cjs`; run affected `tests/ui.rs` wrappers (`answer`, `messages`, `reading`, `compose`). Node needs section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- Apply replies only to acted-on state; after awaits in `ui/standin.js`, change focus/selection only if still selected. Like `standinLogReplace`, clear omitted `Entry` options but keep queue-only fields like `no_draft`. After `ui/app/` POSTs, focus the `tabindex="-1"` card if its button vanished. (evidence: #2794 review-1 3540996ab28c, #3350 review-1 2ad1403ff463)
- Use one setup-to-response deadline in `src/workiq/stdio.rs`. On write timeout kill and await CLI; on response timeout drop only the waiter. Cancel queued writes without partial lines. (evidence: #2793 review-1 01c95ca9e12d)
- Clear peer tool lists containing `Other`, including `src/tool_progress.rs` sources. Sync `tests/chat_workiq.test.cjs` and `tests/ui.rs`; run `ui::a_peers_tool_summary_shows_live_in_the_asking_chat_and_goes_with_its_turn`. (evidence: #2793 review-1 01c95ca9e12d, #2793 ci-1 9a1947745f48)
- In `src/github_events.rs`, match numbered PR events only by number; reserve head/branch fallback for unnumbered ones. When extending polling, keep the short initial `pulls.poll()` and cache-invalidating wakes for every input. (evidence: #2801 review-1 c29d02ab2569)
- Match PR conditions on `proofkin/queue/**` pushes for required `windows.yml` jobs. Keep `ci.yml`'s `windows` call PR-only to prevent mutual cancellation. (evidence: #2811 review-1 860430128066)
- In `src/agent/delegation.rs`, select only `LlmTask` peers for `send_task_with`. Persist restartable IDs before sending; resend identical requests on recovery. `begin_serving` replays a cached result only when the whole task matches. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- Compare snapshots via `identity()` (PID, start time, Windows parent) in `src/agent/workspace.rs` and `tests/agents.rs`; Windows reuses PIDs immediately. (evidence: #2837 ci-1 61e148cd4f79)
- Break multi-repo rank ties by creation time then issue number, even nested in `ui/app/60-workiq.js`, `ui/plan-tree.js` and `src/tracker/suggest.rs`. Match server patterns and limits for `ui/app/` squad, peer and `squad:folder` parsing/prefill. (evidence: #2836 review-1 59a9f9ebbc5c)
- Clear terminal fields like `finished_ms` and `output` on return to Waiting. Acknowledge runner actions only after recheck/save; atomically close requests at scheduling end. Return 409 with reason for runnerless `src/ui/queued_resume.rs` checkpoints. (evidence: #3350 review-1 2ad1403ff463)
- In `src/ui/compress.rs`, weaken or vary strong ETags by encoding, sync conditional matching and retain `Vary: Accept-Encoding` on 304s. (evidence: #3349 review-1 0c2a932ba449)
- Defer head scripts using `document.body` in `e2e/tests/self-test.spec.mjs` fixtures. (evidence: #3349 review-1 0c2a932ba449)
- For inbox script load/execution changes, sync `tests/inbox-page.test.cjs`; run `ui::the_inbox_setup_controls_work_on_the_whole_page_with_its_scripts_in_order`. (evidence: #3349 ci-1 a071c35888db)
- In `src/hook_setup.rs`, restore reachable base files before hooks: wrappers, `VAR=1 sh x.sh` prefixes, TOML/JSON/JSONC lefthook files and base-tree globbed `extends`. Reject unresolved dependencies. (evidence: #3352 review-1 8bddd477da3a)
- After hooks in `src/hooks_check.rs`, sandbox Git or rebuild trusted metadata before host Git touches scratch. Keep empty hooks read-only. Hide daemon sockets and resolved targets, including Nix, Guix and Docker Desktop WSL. (evidence: #3352 review-1 8bddd477da3a, #3428 review-1 ce1b05c6eb3e)
- Prepend fake tools to test `PATH`; don't replace Unix dependencies like `cat`. (evidence: #3352 review-1 8bddd477da3a)
- In `e2e/perf`, verify the opened seed's ID and size before loads; other `startAgent()` sessions can become default. In `measure.mjs`, propagate unavailable timings, never zero, which bypasses `judge()`. Show uncapped heaviest stacks in reports and budget misses. (evidence: #3361 review-1 db8169ee48c1)
- Use `src/runs/index.rs` in-memory counts and summaries, not `RunRecord::list` parsing every `run.json`. In `src/ui/runs.rs`, read checkpoints first or retry version changes; test finishing-run handoff. (evidence: #3356 review-1 d7903fee746c, #3435 review-1 5aabb3212b6c)
- Return all background-cached API fields initially with defaults and `state_at_ms: null`; bound refresh waits and serve the current snapshot. (evidence: #3356 review-2 9286cd4dd281)
- Allow generous response/startup waits in `tests/ui.rs` and `src/evidence.rs` for busy Windows workers. Test that saved-state replies precede refresh, not tight timings. (evidence: #3356 check-1 c0b82ae0cc09, #3431 check-1 4bdcb151384a)
- Before timeout-only `GithubFailure` in `src/fix_main.rs`, check all attempts' job outcomes and timeout annotations; exclude human cancels. No failed tests isn't proof. (evidence: #3360 review-1 fc845c56d629)
- Page all annotations in `scripts/ci_cancelled.py`; only `BlobNotFound`, 404 and 410 mean missing logs. Judge `windows.yml` and `ux.yml` cancellations per job; `always()` aggregates can fail on cancels. (evidence: #3360 review-1 fc845c56d629)
- Use `git diff --name-only --no-renames` in `src/check_scope.rs` to expose deleted paths. (evidence: #3354 review-1 62e62058bc2d)
- For `ui/plan-text.js` or `ui/plan-suggest.js` step options, sync `tests/plan_suggest.test.cjs`; run `ui::ctrl_space_opens_the_plan_suggestions_at_the_caret`. (evidence: #3354 ci-1 d0386701765c)
- Pair `min-height` with `flex: none` in `ui/app.css` scrolling columns like `.chat-list`. Keep errors and `.develop-status` visible; uncap `.image-attach` during `.attach-pick` and raise composer cap. Test `scrollHeight <= clientHeight`, not `toBeInViewport`. (evidence: #3355 review-2 fc2f2243cf6e, #3991 review-1 db1a2dff540e)
- In `src/inbox/actions`, treat absent handlers as inactive; block draft sign-off and sending to keep practice drafts private. Sync exact refusals and run affected `tests/inbox.rs` draft sign-off API tests by name. (evidence: #3355 review-1 be4d7ad99e1f, #3355 ci-2 0f263b1cb808)
- Bind `src/plan/owner_merge.rs` protected-file approval to the full patch hash, or else to head, base branch and base commit. Deduplicate by all four in `src/plan/controls.rs` to replace stale approvals. (evidence: #3353 review-1 178b103a9f5c, #3432 review-1 39f7ec033e28)
- Reload the profile for `src/ui/` owner checks; use the current GitHub account, not startup state. (evidence: #3353 review-1 178b103a9f5c)
- Test `tests/app-loader.cjs` changes in `tests/app-loader.test.cjs` with bare `loadApp({})` and a test-owned redeclaration. (evidence: #3426 review-1 bf4e32f14c1d)
- Compile Linux-only `os: unix` tests with `#[cfg(unix)]`; skip elsewhere at runtime for `scripts/evidence.py`. Supply Bubblewrap, writable runtime folders and listeners in `.github/workflows/ci.yml`; allow sandbox skips only locally. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/llm/policy.rs` and doctor, canonicalize full programs before parent checks and home paths before grants. Don't strip `..` textually or trust `symlink_metadata`. Preserve quotes in `check_command`; test a spaced home. (evidence: #3429 review-1 689c24c358c9)
- In `src/plan/merges.rs`, recheck `has_turn`, `unless_stopped` and `may_merge` after awaits just before merging. Recheck GitHub holds periodically even on unchanged heads; retry failed writes like `unresolve_thread`, never claim success. (evidence: #3427 review-1 e0b09b173dad)
- Trust hidden GitHub Proofkin markers only from writers verified by `Author::counts` or `collaborator_can_write`; markers are copyable. (evidence: #3427 review-2 44d1feeef2b2)
- In `src/agent/pull_rounds.rs`, defer review check timeouts on every rerun, including `check_clean_merge` and early `deps` returns. Parse `run_check_command` output first so earlier Cargo failures still fail. Keep CI-fix strict. (evidence: #3431 review-1 63d9b5655176)
- Use the release/draft per-agent lock for deletes and moves in `src/factory/store.rs`. Sync every accepted request shape, including `required`, to `docs/agent-factory/spec/openapi.json`. (evidence: #3430 review-1 d893c2f01b22)
- Start housekeeping at owner startup, not only `ui::start` in `src/main/agent.rs`. Support non-`--ui` profiles and signal deletions durably to pages. (evidence: #3430 review-1 d893c2f01b22)
- Treat blank successful `gh` bodies as unreadable JSON in `src/tracker/api.rs` for merge retries; test empty/truncated replies. On exhaustion, keep PRs queued in `src/plan/merges.rs` with a GitHub wait, not `Waiting::Person`. (evidence: #3433 review-1 1bc22d4cf129)
- In `src/github/pull_requests.rs`, pin head, base branch and commit around `/pulls/{number}/files` and `baseRefChanges` comparisons for base-dependent checks; compare API caps at 300 files. (evidence: #3432 review-1 39f7ec033e28)
- For `src/plan/merges.rs` queue or owner-merge changes, run `pull_reviews` test `a_pull_request_its_owner_merged_while_the_boss_checks_it_leaves_no_note`. (evidence: #3432 ci-1 a7bd359b7000)
- In `ui/app/10-core.js` and `src/ui/versioned.rs`, accept only newer replies and cache-`since` matching deltas. Keep versions monotonic across restarts; retry event reads with bounded backoff. (evidence: #3434 review-1 7a7e5723e863)
- Check automatic loads including `ui/app/70-live.js` events and `loadState` before documenting card reads in `docs/web-ui.md`. (evidence: #3434 review-2 315ce5acc16d)
- Require `ci_started` and no running non-Proofkin checks before acting on PR failures; `ci_state` misleads mid-run or with empty/Proofkin-only rollups. (evidence: #3494 review-1 7bb4055d86cb)
- Serialize gathering, tending and Decline in `src/repo_lessons/proposals.rs` per repository, not via global `TENDING`. In `src/ui/repo_lessons.rs`, reserve before spawning timer work; release afterward. (evidence: #3494 review-1 7bb4055d86cb, #4168 review-2 92b4cb16e2a7, #4168 review-3 b1b8dd6632de)
- Check `carry_round` support (review and CI-fix only) before cancelling to move a step. Call `start_log` with the round name even without model attempts so `PullSeen::saw` gets `progress.log.round`. (evidence: #3493 review-1 3d4883acb079)
- Retry unreadable saved attempt counts in `src/agent/ci_start.rs`; never assume zero. Allow only explicit owner requests meanwhile. (evidence: #3493 review-1 3d4883acb079)
- Restart `src/ui/pages.rs` pagination on lost anchors, never guess. In `ui/inbox.js`, send find/filter chips on every page and summary request; reset cursor on changes. (evidence: #3492 review-1 756778752583, #3504 review-2 275989d31253, #3504 review-3 3334f300d015)
- Check collection versions before merging `ui/inbox.js` or `ui/standin.js` pages; retry stale ones. Discard item replies after live removal. Inbox `revision` alone misses `record_triage`, `retriage_at` and `grade_with` changes. (evidence: #3504 review-1 e8bf5560fe77, #3559 review-1 868a45554818)
- Avoid `CARGO_BUILD_JOBS: "1"` in `.github/workflows/ci.yml`; serial codegen/linking wastes the four-core runner on 43 test binaries. (evidence: #3525 review-1 d2f241d29084)
- Keep `failure`, `waits`, `model`, `effort`, `not_affected` and short `reason` in `src/ui/live.rs` summaries; fetch `output` via `GET /api/tasks/{id}`. (evidence: #3524 review-1 54fae2bccb40, #3524 review-2 fee84d042670)
- Audit whole-list users on pagination, including `stepRetryChoice` in `ui/app/25-first-steps.js` and `runStatsSaved` in `ui/app/30-squads.js`. (evidence: #3524 review-1 54fae2bccb40)
- For step cards, sync `tests/step_activity.test.cjs` and `tests/develop.test.cjs`; run `ui::the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff`. (evidence: #3524 ci-1 335dbec7ed47)
- Reload Settings on input changes, including `inbox-repos` on `repo-accounts`. Recheck branches on timers/reconnect, not just `/api/github` changes. In `ui/app/35-plan-settings.js`, overlay only current-load saves. (evidence: #3544 review-1 c3dfecd04ac2)
- Near `github = answer;` or `renderDepsRepos()` in `ui/app/55-github.js`, sync `tests/settings.test.cjs` regex; run `ui::the_merging_card_turns_taking_over_dependency_bot_pull_requests_on_per_repository`. (evidence: #3544 ci-1 c7e21b33735a)
- Sync first-view API loads at both scales in `tests/load-budget.test.cjs`, and rendering in `tests/perf-page.cjs` and `tests/inbox-rows.test.cjs`; run both `ui::the_first_view_keeps_its` budget tests. (evidence: #3545 ci-2 53123d4c9b35, #3993 ci-2 0576bce239f4)
- Before inbox deletion, stop or await all work by request ID across answers and revisions, even model-waiting handlers without saved runs. (evidence: #3545 review-1 0297af915618)
- Batch `ui/inbox.js` calls by `MAX_BULK` (1,000); keep failed IDs for retry, including Undo. After actions, remove filtered-out rows and refresh totals without scanning all pages. (evidence: #3545 review-1 0297af915618, #3559 review-1 868a45554818)
- Gate strict Node timings on `PROOFKIN_STRICT_LOAD_BUDGET`, as in release `latency` (`tests/task-rows.test.cjs`). (evidence: #3560 ci-1 9516dcfdb982, #3560 review-4 885bfaec9888)
- In `src/schedule.rs`, require a persisted running marker before start; keep the checkpoint link until the result is recorded. (evidence: #3789 review-2 ec7a6c3f7f35)
- Render closed `ui/inbox.js` `<details>` on `toggle`, page by page. Derive IDs, counts and find matches from data, not mounted rows. Stub all used methods, including `refresh()`. (evidence: #3560 review-3 98ed846b280b, #3560 review-4 885bfaec9888)
- In `src/factory/`, reserve before snapshot reads or validate under the reservation lock; release on failure. All draft writers must check and take reservations atomically with commit under one lock. (evidence: #3598 review-1 b2d3d2d4aec3)
- Finalize all `src/ui/factory.rs` tasks, even save or `runner::fail` errors and orphan cancels: clear saved markers and publish terminal events. Retry lock timeouts without losing results. (evidence: #3598 review-1 b2d3d2d4aec3)
- Track all fields including selects and checkboxes in `ui/app/10-core.js` unsaved guards. Clear on programmatic resets like `ui/tools.js` `endSkillEdit`; allow opt-outs like the lessons-repair worker picker. (evidence: #3599 review-1 7813a145b682)
- For `ui/app/` confirm/dialog guards, sync `tests/signoff_changes.test.cjs`; run `ui::the_signoff_card_lists_work_and_renders_the_patch_as_text`. (evidence: #3599 ci-1 62a118a0a4ca)
- Ground stand-in answers only in owner sources; asker attachments only clarify, so take a message if only they answer (`docs/trust.md`). Test that `StayQuiet` ignores off-topic, unmentioned-owner questions even if attachments name a topic. (evidence: #3597 review-1 7bc35b2f73a1, #3597 review-2 1dfa19bd0ebe)
- Match `src/attachments/m365.rs` to `src/workiq/content.rs`: null/empty `sensitivityLabel` is `unlabeled`; missing is refused `unknown`. Test both with `unlabeled` allowed. (evidence: #3597 review-2 1dfa19bd0ebe)
- When tightening `src/factory/release.rs` `release::load`, retain old records in `catalog::to_evaluate` and `catalog::pending` for full re-evaluation/replacement. Block approval and rejection in `answer`. (evidence: #3651 review-1 a8090564b310)
- Never hide Add a topic or links solely on `possible_never` in `src/standin/missing.rs`. Test ordinary questions with synonyms like raise, private, secret and credential. (evidence: #3649 review-1 26125f653d42)
- Check metadata before every checkout read, including `.proofkin/skills/` in `src/repository_skills.rs`; reject files over twice the limit (CRLF at most doubles size). (evidence: #3672 review-1 350b914e3078)
- For `ui/app/` page-load, idle, live-event or reconnect read changes, sync `tests/live_volume.test.cjs`; run `ui::an_idle_page_reads_no_collection_and_a_change_or_reconnect_reads_only_what_changed` and `ui::the_page_loads_its_panels_only_once_signed_in`. (evidence: #3671 ci-2 b5a364683f9f, #4151 ci-1 18d6e10f27e8)
- Keep writer restrictions across all `src/pulls/ci/comments.rs` CI-fix rounds regardless of failed-head time. Only 'wait for main' may expire on taking newer main. (evidence: #3673 review-1 6e151d091ff6)
- In `src/pulls/ci.rs`, treat unparsed failures like TAP `not ok` as unknown against main. Normalize Cargo and `TEST FAILED lib::...` names. Give a job that hit `timeout-minutes` one free rerun, then blame the change and send logs to CI fix. (evidence: #3673 review-2 14ade52c8c44, #3968 review-1 5b11588eb318)
- Poll PR heads waiting for main and allow base updates even after model rounds expire. Check `can_fix_ci` callers in `src/agent/pull_requests.rs` so retries resume when main recovers. (evidence: #3673 review-2 14ade52c8c44)
- Version chat-memory rebuilds; reject older receipt lookups. `src/chats/memory/update.rs` rebuilds missing/corrupt memory from `Memory::default()`, reusing names like `i1`. (evidence: #3963 review-1 52838a4f1a6c)
- For `ui/app/` answer links, load history to find and focus the question, even across pages. In `ui/app/23-chat-memory.js`, judge panel openness by visibility, not loaded data. (evidence: #3963 review-1 52838a4f1a6c)
- Set `RunPauses::set_keep` before `spawn_plan` exposes `src/plan/controls.rs` controls, or reject wait changes until then, so releases survive restart. (evidence: #3967 review-1 a2233de72a74)
- In `src/ui/plan_controls.rs`, checkpoint wait changes with ordered audit events; replay unpublished ones on restart under `starting`. Read and validate saved runs outside that lock, then lock, re-fetch control and recheck dependencies. (evidence: #3967 review-1 a2233de72a74)
- In `src/fix_main/placing.rs`, check targets with effective settings, including model defaults; preserve plan text. Place predecessors first or reconcile so reviewers differ from authors in any text order. (evidence: #3969 review-1 92ee3b2a599b)
- Ignore temporary load for lasting placement fallbacks; wait for capacity at runtime. Skip paused peers and exclude kept-off members from `src/plan/placement.rs` draining alternatives. (evidence: #3969 review-1 92ee3b2a599b)
- For drafted timeout changes, including conventions and fan-in, run lib test `a_drafted_fan_in_step_gets_the_conventions_timeout`. (evidence: #3940 ci-1 aa919874180c)
- In `src/runs.rs`, keep ship claims `Pending` during CI waits after opening-check timeouts. Never prove on step failure or unmerged closure. Identify claims by shipped test coverage, not check names. (evidence: #3971 review-1 2f9d21eba7c3)
- Persist PR opening results like `open_on_latest_base` timeouts in `src/agent/pull_requests.rs` PR updates. Restore and test worker restart, which skips opening. (evidence: #3971 review-1 2f9d21eba7c3)
- In `ui/plan-graph.js`, route `t.progress.opening_warning` via `fromTasks` as `openingWarning` to live cards. Hide dedup-only `t.note`. Test in `tests/plan_graph.test.cjs`. (evidence: #3971 review-1 2f9d21eba7c3)
- Load Windows DLLs like `icu.dll` dynamically; return `None` if missing, as static `#[link]` blocks startup. Don't infer IANA names from `TZ` syntax; POSIX `UTC-2` reverses offsets. (evidence: #3993 review-1 b8788d961309)
- Downgrade only scheduling uncertainty from eligible offline allowlisted peers: `src/plan/checking.rs` branch routes and `src/ui/ops.rs` `warn_of_unknown_repos`'s `tracker_repo_unknown`. (evidence: #3993 review-1 b8788d961309)
- Compare Playwright layout measurements in one `evaluate` in tests like `tests/composer_modes_layout.test.cjs`; live updates shift `boundingBox()` results. Install Playwright in `e2e/` for `tests/composer_layout.test.cjs`. (evidence: #3991 ci-3 f8db6ef1b519)
- In `src/pulls/ci.rs`, require one main run matching all `blamed_jobs` failures by whole normalized diagnostic blocks, unordered with duplicate counts. Exclude generic `GATE FAILED` and `##[error]<job> ended: failure`. (evidence: #3994 review-1 ee047baf3793, #3994 review-2 28e9ea245e8f)
- For stalled `src/agent/pull_requests.rs` PRs, defer `retry.compared` while `MainFailures::pending()` on main's latest push, even with open P0. Read job logs once per look via `StalledCi::compare`, not blocking `ci_log`. (evidence: #3994 review-2 28e9ea245e8f)
- In `src/fix_main/revert.rs`, keep fixes active for any unfinished issue run, including stopped replacements and `auto-resume.pending`, or open/merged PR. Treat alternative PRs or conflicting verdict lines as inconclusive; ignore PRs only in explanations. (evidence: #4014 review-1 3606ca702ab0, #4014 review-2 5f58b223acb1)
- In `src/ui/fix_main.rs` `fix_progress`, count review, `approve`, PR or ship steps as shipping when running, in review, with open/merged PR, or `waiting` after all `after` steps finish. (evidence: #4014 review-2 5f58b223acb1)
- For new signed fields on `Evidence` or `CheckResult`, clear measurements in `drop_measurements` or send only to compatible peers; older verifiers re-sign different bytes despite `skip_serializing_if`. (evidence: #4015 review-2 5cdc37c76910)
- Sandbox checkout probes like `cargo clippy -V` and `rustc -V`, or use trusted binaries without checkout config; Cargo aliases and `rust-toolchain.toml` `path` can run repo code. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- Parse `&&` parts separately in `src/toolchain.rs` `Selection::of` and `src/pulls/ci/rust.rs` `selected`. Keep `cargo fmt`'s `+toolchain`; compile with CI's release. Don't measure wrappers or conflicting selectors; detect Clippy by command. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- Save `src/backlog/` issue-text drafts only via `save_draft`; retain approval only for issues wholly written by tracker account or writers. Reread before starting; public text is untrusted. (evidence: #4016 review-1 a4b304143ffe)
- Count all folded issues in `src/backlog.rs` sets, even retried failures and outside-plan runs. Resolve bare numbers in `src/backlog/follow.rs` via the run's work-repo tracker, not profile default. (evidence: #4016 review-2 50c2c886fb19)
- In `src/pulls/reviews.rs`, align boss and worker reply/resolver checks by step identity; match resolver and step logins before crediting the step. Test separate accounts, boss first, resolving after an upheld decline. Keep verified reopening notices until a later verified marked answer. (evidence: #4020 review-1 31d13e1d19bc)
- Record denied writes, not reads: `bridge/index.mjs` uses `refused_writes` for Edit/Write and `refused_commands` for Bash; `src/llm/copilot/permissions.rs` uses `Workspace::denied_command`. Return both lists even on errors. (evidence: #4018 review-1 b527ff2e80fa)
- In `src/agent/pull_rounds.rs`, check all refusals against all answers, even `Fixed`. Never resolve with outstanding or unattributed refusals; report every blocked file and rule. (evidence: #4018 review-1 b527ff2e80fa, #4018 review-2 434524bb0bc4)
- List each `.proofkin/` file once in `round_files`, including lessons PR files; run `pull_reviews` test `a_lessons_repair_round_that_changes_a_check_is_refused_unpushed_and_unanswered`. (evidence: #4018 ci-1 9d2884b81bc2)
- In `src/ui/develop/routes.rs` and `ui/develop.js`, treat truncated/unknown `run_plan_after` history as possible starts or keeps, not failures. (evidence: #4045 review-1 226ecca3eccd, #4045 review-2 d0d7fedb8b33)
- Handle disjoint held-message refreshes (20+ new) in `ui/develop.js`. Preserve expansions; update targets from data like `earlier_tasks`, checking identity and cursor. (evidence: #4045 review-3 cf45b46234ef)
- Expose writes on the next `src/ui/live.rs` or `src/ui/cached.rs` read: await their refresh via `read_current`; stamp eventless CLI trust-list or knowledge edits. (evidence: #3992 ci-1 497cb21183d0, #3992 review-3 bb78c1b8e279)
- Store `shared.port` before `tunnel::resume` in `src/ui.rs`; port 0 mismatches saved Dev Tunnels and breaks remote hosting on restart. (evidence: #3992 review-2 11567dc15fec)
- Keep shared `ui/app/` state in functions like `live()`, not top-level `let`; `tests/app-loader.cjs` runs only function declarations. Run `ui::a_burst_of_live_events_redraws_each_affected_pane_once`. (evidence: #3992 ci-2 766ae58bafb0)
- In `src/ui/plan_runs.rs`, rebuild missing checkpoint siblings before finished states; `add_task` prunes. Restore all fields, including `issue` and `plan_issue` from `progress.tracked`. (evidence: #4053 review-1 26e49c9a9698)
- In `ui/app/40-schedules.js`, merge successful saves immediately around later changes even if later reads drew first. Run `ui::live_schedule_reads_coalesce_and_late_replies_preserve_pauses_and_finished_runs`. (evidence: #4053 review-2 f9031fbd60b6)
- Compare `ui/app/` cold-load misses with recent main runs on the same fixture; 10x `GET /api/state` is noisy (#4152) and warn-only via `fixture_modes` in `e2e/perf/budgets.json`. (evidence: #4054 ci-1 e481208eca82, #4054 review-2 97726a8a203e)
- In `ui/app/40-schedules.js`, don't infer freshness from start order. Merge only unchanged `scheduleParts()` via `mergeSchedule`. Skip drawing for pending follow-ups at most once consecutively. Keep each reply's `time_zone.offsets` with its rows. (evidence: #4054 review-1 6b19f8ab175c, #4054 review-3 66d675d2f57d)
- In `e2e/perf/report.mjs`, limit warn-only `fixture_modes` to slow timings. Fail `perf` on missing, failed (`e.failure`) or pending (`e.pending_ms`) answers; test each. (evidence: #4162 review-1 89900f9f8384)
- Pass required approval explanations as request arguments like `run_plan`'s `note` (`Approval.why`); `Message::asking` shows only change summaries. (evidence: #4160 review-1 aa747c130787)
- Show `Conventions::parse` `skipped` keys as well as `Err` in all readers, including `src/pulls/round_model.rs` and `plan_conventions` in `src/ui.rs`. (evidence: #4158 review-1 7ff585fb92c8)
- Stamp all `src/ui/playbooks.rs` listing inputs, including active factory release manifest and files. Never rely solely on `(modified, len)` in nonexpiring caches; same-tick, same-size edits stay stale. (evidence: #4151 review-1 94588ace6bac, #4151 review-2 d26708488b5d)
- Before owner-triggered `ui/app/` reads like post-save reloads, remove the `currentLoad().reads` entry so `api()` won't reuse stale replies. Test during an active load. (evidence: #4151 review-1 94588ace6bac)
- After awaits in `ui/start.js`, write to current nodes; live `startRender()` can replace them. On Connect close, focus the next step if the opener vanished. (evidence: #4165 review-1 320588ac1ebd, #4165 review-3 cd0835c6f948)
- Match `repo_connect` prechecks in `src/start.rs`: lowercase host and use Connect's exact `RepoRef` lookup so warnings name the actual account. (evidence: #4165 review-2 6506d0de62a8, #4165 review-3 cd0835c6f948)
- Before submitting `ui/repo-connect.js`, await the pending lookup or forward its inputs like suggested `login`; newer `seq` lookups can change the submitted account. (evidence: #4165 review-1 320588ac1ebd)
- Before wrapping in `src/plan_draft/maps.rs`, quote and escape mapped paths and folded-folder names containing controls, `hidden::is_format`, backslashes, double quotes or trailing whitespace. (evidence: #4164 review-1 3ef41a90584d, #4164 review-3 e8e92ffb2e46, #4164 review-4 8c828ff37739)
- Cap total drafting map size, not just entries per repo; retries resend it. Exclude other projects. Even in folded folders, list goal- or issue-named paths tracked at the drafted commit, never guessed ones. (evidence: #4164 review-2 09cd566847b2, #4164 review-4 8c828ff37739)
- Put new claims in new `evidence/claims/<issue>-<name>.json` files; edit other issues' files only to change existing claims. (evidence: #4159 review-1 5800984c2032)
- For Tasks plan-card title/priority changes, sync `tests/plan_priority.test.cjs`; run `ui::a_plans_card_in_tasks_shows_its_priority_and_its_priority_menu_changes_it`. (evidence: #4159 ci-1 70f40b74a641)
- In `src/resume.rs` `resume::mark`, inherit `progress.schedule` when absent so retries stay in schedule filters. Never copy the scheduler launch link. (evidence: #4173 review-1 0ff708fda3ad)
- After card removal with active `ui/app/` find, refresh find before moving focus. Compute the old position, then pick the replacement among matches only, skipping `.pane-find-miss`; fall back to the heading. (evidence: #4173 review-1 0ff708fda3ad)
- Before clearing legacy fields like `src/schedule.rs` `last_run_id`, migrate ID, start time and status into replacement history like `recent_runs`; older records load with empty lists. (evidence: #4173 review-2 275755818b55)
- For blocking UI work under process-wide permits like `src/ui/runs.rs`, stop dispatch on disconnect; keep permits until active workers finish. (evidence: #4166 review-1 6c7778f561c0)
- During work-starting POSTs like `ui/resume.js`, disable all submitted fields, including late additions; re-enable only on failure with a still-valid preview. When background checks add controls, announce completion in live status without moving focus. (evidence: #4166 review-1 6c7778f561c0)
- Resolve models for `src/plan/escalation.rs` candidates and `src/resume.rs` previews like `Plan::prepare`: step `model=`, plan `model:`, agent model, peer default; include effort and suffixes. Build candidates from the prepared plan to inherit `agent=` MCP servers. (evidence: #4169 review-1 f52b06bfaa72, #4169 review-3 1276dc2e0d22)
- Count paused code-model members in `src/plan/escalation.rs`; let placement wait. Move unpinned fan-in to eligible members; same-peer PR branches aren't strict pins. (evidence: #4169 review-1 f52b06bfaa72)
- Keep accepted PR Retry pending in `src/agent/pull_requests.rs` until round start, or report no-op/pause refusal. Persist numbered asks in `src/pulls/retry.rs` until acknowledged, across rejoins, poll failures, pauses and restarts. (evidence: #4174 review-1 a3da81dfd0ba, #4174 review-3 5dfc6d7ed16a)
- Persist pending CI-fix continuation (`RetryRound`, batch-split state) in round comments; restore from history and reset `poll_after` so restart or set-aside preserves fixes. (evidence: #4174 review-1 a3da81dfd0ba, #4174 review-2 fc374585c22a)
- When gating on new progress fields like `retry_state`, keep legacy behavior only for positively identified old workers (`pull` set, `pull_answer` unset), not merely missing fields. (evidence: #4174 review-2 fc374585c22a)
- Recover lost-reply compaction PRs in `src/repo_lessons/compaction.rs` only for the persisted attempt identity. Prefer saved branch, require `repo.branch` base and settle closed/merged results before redrafting. (evidence: #4168 review-1 8050a60de3ea, #4168 review-2 92b4cb16e2a7, #4168 review-3 b1b8dd6632de)
- Before gathering/fitting lessons in `src/repo_lessons`, settle pending compaction openings and check for any open compaction, even foreign or unrecorded. Hold lessons rather than refuse them against a full skill. (evidence: #4168 review-1 8050a60de3ea, #4168 review-3 b1b8dd6632de)
- Compare whole-step deadlines in `src/plan_draft/kept_parts.rs`; missing `timeout=` exceeds any finite limit. Per-attempt model defaults don't bound `attempts=` retries or check waits. (evidence: #4175 review-1 20d38018a52c, #4175 review-3 0fd138edcbb5)
- Combine owner note and answered questions for revision prompts, dropped-parts exemptions and `ui/app/45-playbooks.js` rechecks. After edits, recheck each loss against the edited plan. (evidence: #4175 review-1 20d38018a52c, #4175 review-2 aec5ec39b513, #4175 review-4 c0c483e8f6f3)
- In `src/plan_draft/kept_parts.rs`, stop removal verbs at keep or negated clauses like `drop X and keep Y`. Test mixed drop/keep lists of steps, claims and waits. (evidence: #4175 review-3 0fd138edcbb5)
- In `src/plan/running.rs` and `ui/app/25-first-steps.js`, hide only old placement/takeover notes. On rejoin restore live capability warnings; keep completion warnings and current failures. Hide rejected pushes only after a new head, including owner pushes. (evidence: #4170 review-2 761e6094b347, #4170 review-3 0b839cecdbab, #4170 review-1 85dbdc77cdf9)
- Before Mark handled replies in `src/pulls/retry.rs`, verify owner-seen comments, thread IDs and head; stop the batch on any change. `reopen_disputes` misses comments predating the resolving reply. (evidence: #4170 review-1 85dbdc77cdf9, #4170 review-2 761e6094b347)
- Pass expected base to the final `CiComments::read` before merge-only pushes in `src/agent/pull_rounds.rs`; `push_pr_commit` leases only head. Test retargeting during that read. (evidence: #4179 review-1 d0947d798fab)
- In `src/agent/pull_rounds.rs`, never drop a checked CI-fix commit: keep it across deferred tries, then push it or hand it over on another `CommentStop`. Test continuation timeout with fake GitHub. (evidence: #4179 review-1 d0947d798fab, #4179 review-3 424472c4ffd3)
- Show changed-comment CI-fix stops without pushes as waiting for a person, not `Waiting::Github`, to allow Retry. Count all post-change pushes except the first (`ci_free_push_used`). (evidence: #4179 review-2 ac4bb7476573)
- In `src/fix_main/github.rs`, page completed push runs to the latest non-cancelled one or exhaustion when judging main. Test 20+ newer cancellations in `tests/pull_reviews.rs`. (evidence: #4178 review-1 29375eb34132, #4178 review-3 910daa0e2a8e)
- In `src/agent/pull_rounds.rs`, recheck saved main waits after slot acquisition, before branch update. On refusal/failure, keep the wait despite `retry.done` or a green unchanged-head rerun. (evidence: #4178 review-2 47f0958cefef)
- In `src/agent/pull_requests.rs`, once `ci_retry.take` consumes a person's Retry, every exit must start a round, keep the ask or say why nothing ran; an early `continue` drops it silently. (evidence: #4178 review-1 29375eb34132)
- Before a step waits for an offline branch holder or is remade elsewhere (`src/plan/checking.rs`, `running.rs`, `remakes.rs`), check that member's managed-machine, ownership and content-grant eligibility with live squad membership and `sent_labels`, not just `result_labels`. (evidence: #4180 review-1 b64a1b1868c4, #4180 review-3 8bfa51fa9c7d, #4180 review-4 b708e20a3fa7)
- In `src/plan/holder_waits.rs`, time give-up limits from the holder's latest recorded departure, else the wait's start. Test a second drop between polls, a connected upgrading holder and a usual absence at another time. (evidence: #4180 review-2 1114b5aa4ad9, #4180 review-3 8bfa51fa9c7d)
- Give plan waits that end without the owner their own state in status, grouping and progress, not `PeerPaused`, which shows Paused or Needs you. On give-up, warn the owner once, at that moment. (evidence: #4180 review-1 b64a1b1868c4, #4180 review-3 8bfa51fa9c7d)
- In `e2e/perf/perf.spec.mjs`, start refresh-wait reads mid-refresh; POSTs return after state catches up. Retry up to five reads (`readAfterChange`), else warn as not measured, never fail. Subtract a wait from one budget only if another truly judges it. (evidence: #4266 review-1 1944aba05a2e)
- When reading conventions from Connect copies (`src/github/clones.rs`), refresh them on every path: offline `schedule add`, idle refresh, scheduled starts, resumes. Select by project repositories, not folder names. Test a stale copy. (evidence: #4451 review-1 1c6a165c961b, #4451 review-2 ff19397e5d17)
- Report repositories with unread or omitted conventions in plan checks and runs, not only the draft header. Filter omissions by repository in `Linked::within` (`src/plan/conventions.rs`) to exclude other projects. (evidence: #4451 review-1 1c6a165c961b, #4451 review-2 ff19397e5d17)
- Include the host when looking up linked clones or Connect copies, as in `src/plan/conventions.rs`; folder and slug alone can match a same-named repository on another host. (evidence: #4451 review-1 1c6a165c961b)
- In `src/ui/`, derive the recorded actor from the signed-in account, not a fixed `you`. Never let headers like `X-Proofkin-From` override the session; call client-supplied origins reported, not verified. (evidence: #4452 review-1 eea07e844ddc, #4452 review-2 d3dd7566f8c7)
- Clear pending audit records only after `AuditLog::try_append` succeeds, live and in recovery. On replay, deduplicate only the audit append; still publish the activity line, since the feed starts empty. (evidence: #4452 review-3 17c74c2f4143)
- For a new audit kind or source, add its filter chip in `ui/pane-pages.js` and map its real actor in `AuditRecord::by()` (`src/audit/search.rs`) and `asker` (`src/audit_export.rs`), including records copied into resumed runs. (evidence: #4452 review-2 d3dd7566f8c7)
- For cancellable model runs in `src/ui/ops.rs` or `src/plan_draft.rs`, check Stop before every execution, including retries and the gaps pass; make `executor_for` startup cancellable with cleanup. Test Stop during answer checking. (evidence: #4454 review-1 10ed7d8d01f5)
- In `src/factory/draft.rs`, pass authorized effort unchanged through executor validation; fit it to the model only at the provider boundary and report the effort used. Test differing supported and allowed efforts. (evidence: #4454 review-1 10ed7d8d01f5)
- In `ui/app/45-playbooks.js`, load drafting defaults before enabling Draft plan; reload on model/effort policy changes. Use the effective drafting model, not the task default, for display and `/api/images/takes`. (evidence: #4454 review-2 cbe5f378a2f1)
- In `src/agent/tasks.rs`, check a worker's copied MCP grant (servers, tools, `changes`, peers) against the owner's current offer, and again after a queued task gets its slot, before MCP sessions open. (evidence: #4446 review-1 27d0c6b7ef84, #4446 review-2 448defbaaa07, #4446 review-3 472d409c162b)
- In `src/workers/skills.rs`, filter worker skills by task requester before adding their text to instructions. Checking only for `Private` leaks skills to allowed peers they weren't shared with. (evidence: #4446 review-4 7080ba1486a2)
- In `ui/workers.js`, compare Edit's MCP choices with a dialog-open snapshot, updated from what each successful save sent, not live offers; else refused tools are sent and servers unticked mid-save stay granted. (evidence: #4446 review-2 448defbaaa07, #4446 review-3 472d409c162b)
- For `ui/app/` POSTs that queue work, treat dropped connections as unknown outcomes like timeouts, not failures. Judge 202 by status via `api`'s `answered`, and bound the body read: `limitedFetch` clears its timeout at headers. Test rejected fetches and rejected or stalled bodies. (evidence: #4475 review-1 6a0f60aa3414, #4475 review-2 523904a23f67, #4475 review-3 ee6a05d0c685)
- In `ui/app/25-first-steps.js`, keep a pending retry message when a redraw brings `retry: null` but the step's status and times are unchanged. `src/ui/plan_runs.rs` can send that before the Waiting state. Test a redraw where only `retry` changes. (evidence: #4475 review-3 ee6a05d0c685)
- When requests can join work already taken, as in `src/plan/retry_now.rs`, record a take or join time per request, not one shared time. Otherwise the log shows a request taken before it was asked. Assert the logged time order in a test that joins after the take. (evidence: #4475 review-2 523904a23f67)
- In `src/llm/policy.rs` and `src/llm/policy/patterns.rs`, exempt only a search's pattern from path checks, never its file arguments, even quoted ones. Test that `rg` with a harmless pattern and a quoted file path containing `..` that leaves the workspace is refused. (evidence: #4478 review-1 a2c32b3da0b6)
- Before a same-peer restart, confirm the old provider session ended: await teardown outside `serve_task`'s cancellable body, and treat timeouts, pauses and closed replies in `src/llm/bridge.rs` as unconfirmed. Gate on peer version; older peers reply before teardown. (evidence: #4453 review-1 404676b23af9, #4453 review-2 60cac0a905ac, #4453 review-3 4766021c7d38)
- In `src/plan/step_clock.rs`, deduct each sleep once: reconcile boss and peer overlap, key totals to a stable reporter generation, not `Progress.attempt`, and detect sleep before publishing fresh activity. Test late `slept_secs` reports and paused steps. (evidence: #4453 review-1 404676b23af9, #4453 review-2 60cac0a905ac)
- When changing which tasks get an activity reporter in `src/agent/tasks.rs`, sync fake models' activity assertions in `tests/agents.rs` and `tests/deploy.rs`; run `agents::copilot_activity_reaches_the_requester_as_part_of_running_progress` by name. (evidence: #4453 ci-1 f998821c21ef, #4453 review-4 c36d38615db8)
- For issue-link or `track:` changes in `src/plan.rs` or `src/plan/managed.rs`, check issues on GitHub Enterprise hosts too and sync `tests/plan_draft.rs`; run `cargo test --locked --test plan_draft a_draft_reads_its_issue_where_it_is_and_its_plan_names_that_one`. (evidence: #4458 ci-1 40918357cf2c)
- Before a `docs/` page blames a limitation on GitHub, check whether other code already reads that data, e.g. step-timeout annotations in `src/fix_main/github.rs`. If it does, describe the limit as that one Proofkin rule's own restriction, not as something GitHub doesn't show. (evidence: #4595 review-1 15eb4804e70a)
- In `src/llm/copilot.rs`, redact command output before cutting it to a tail, carrying state across reads: a cut can drop a private key's BEGIN line, and tokens can split over several reads or follow color codes. Keep a bounded, redacted end of overlong single lines. Test each case. (evidence: #4589 review-2 a9c8fbd5c1b1)
- Don't treat Copilot CLI `detailedContent` as whole output in `src/llm/copilot.rs`: past about 20 KB it is absent or only the start. Get the end from the saved file, and keep a background command's tail across reads, since its last read may hold only the exit code. (evidence: #4589 review-1 42fcda36986b)
- Before opening a file named in tool output, as `Saved to:` in `src/llm/copilot.rs`, require that it belongs to this CLI session and reject symlinks atomically at open; the note can be forged. Skip the read once the command is known to have succeeded. Test a forged note. (evidence: #4589 review-3 73eafe29b849)
- In `src/plan_draft/scheduled.rs`, treat a goal as a schedule's plan only on clear evidence that the plan itself recurs, not on `It runs every 30 minutes` or a verb missing from `CHANGES`. A wrong guess silently drops claims and sign-offs. Test ordinary code goals that mention recurrence. (evidence: #4596 review-1 0a14fa9852a6)
- In `src/ui/schedules.rs` updates, compare the resolved plan with `current.plan` before requiring sign-off confirmation; a `plan` field being present doesn't mean it changed. Test a PUT that sends the unchanged saved plan with a new time. (evidence: #4596 review-1 0a14fa9852a6)
