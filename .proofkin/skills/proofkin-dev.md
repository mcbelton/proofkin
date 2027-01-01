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
- After your last edit to `ui/` or `tests/*.cjs`, also in a review round or a CI fix, run
  `node scripts/page-tests.mjs` and fix what fails: about two minutes, without a build. It finds
  a test elsewhere that expects the page as it was. It can't run those that get arguments from
  `tests/ui.rs`: run the ones of the area you changed by name. A new test that needs more than
  node goes in the script's `NEEDS_MORE`.
- Don't put a script or a file's text inside a shell command (no `@' ... '@ | python -`, no
  heredoc): the check of your commands reads it as paths and refuses it, with the calls sent
  beside it (#4822). Edit files with the edit tool. For a script, create
  `.proofkin-tmp/<name>.py` with the create tool, then run `python .proofkin-tmp/<name>.py`.
  Search with the grep tool, or in single quotes without escapes (`'one|two'`, not
  `"one\|two"`). Name paths from the workspace's top: no `cd`, no `..`, no `src\*\*\*.rs`.
  Never set `TMP` or `TEMP` in a command: Proofkin does that in front of each one, and setting
  them again is refused.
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

- Sync `tests/fixtures/pull_review_gh.cjs` with merge `gh`, round-count or person-wait text changes; run affected `tests/pull_reviews.rs` tests. (evidence: #1719 check-1 29d8642942b0, #2579 ci-1 b58a8fb5a9f6)
- In `src/tracker`, block issue creation, start and continuation when existing-issue reads fail or are unknown. Omit hidden comments (`isMinimized`, `minimizedReason`) from tasks. (evidence: #1801 review-1 f18c35e2f28c, #2546 review-1 fa68ed858fb2)
- In `tests/agents.rs`, assert only tested profile-store fields, not whole stores; background writes cause flakes. (evidence: #1812 review-1 e91691c3f7f5)
- Pass `ux` for `ui/app.css` or `ui/app/` changes in both themes and all widths, including 1024 px. Support screen-open calls on the e2e agent or handle absence without error toasts. (evidence: #1837 ci-1 27d436d4263c, #1837 review-1 608e0020d21d)
- Rename display labels crate-wide, including `src/start.rs`, CLI hints, feeds, audits and cancellations; preserve stored values. (evidence: #1876 review-1 fe221eeb4e16)
- For Azure Repos `az` changes, sync `tests/fixtures/azure_repos_az.cjs`, lock every call with `state.lock` and run affected `tests/azure_repos.rs` tests by name. (evidence: #1895 ci-1 4a99f0995c5a)
- Sync and run `tests/machine-charts.test.cjs` and `tests/capacity-proposal.test.cjs` for machine hours, cost, capacity or upgrade-note changes. (evidence: #1907 ci-1 e1b9a5acf690)
- Protect `.proofkin/**` and similar paths by actual PR/step changes, not text (`src/ui/develop/never.rs`). In `src/agent/tasks.rs`, name changed protected files and allow remaining retries; exempt Git revision reads like `git show HEAD:.proofkin/x.md` and `:path`. (evidence: #1913 review-1 2bfd2e417e07, #2441 review-1 96342d01d49b)
- In `order_queue` (`src/agent/slots.rs`), prioritize only within a requester; keep cross-boss arrival order unless `--honor-priority all`. (evidence: #1912 review-1 c28f36702b3b)
- Neutralize mentions, links and Markdown in untrusted peer names and text in owner PRs, issues and comments, e.g. with inline code. (evidence: #1990 review-1 2bdcf4500857)
- In `src/plan/running.rs`, keep non-allowlisted pins failing as 'not connected' on reroute. Run `agents::plan_steps_after_a_failure_are_skipped`. (evidence: #2023 review-2 1b226d775329)
- In `src/plan/step_clock.rs`, bound paused states like merging separately; conflict resolution and Claude/Codex runs lack limits. In `absences::expected_ms`, cap only timeout-covered time. (evidence: #2023 review-1 9e6d9e8fc2c9, #2088 review-1 e4c1cb9af67d)
- In `src/presence.rs`, learn absences only during agent uptime; restart outages aren't watched time. (evidence: #2023 review-1 9e6d9e8fc2c9)
- Include all visible button text, badges and counts in `aria-label` or omit it (`ux` axe `label-content-name-mismatch`). (evidence: #2083 review-1 b9776810c182)
- Seed `/api/state` UX data in `e2e/agent/start.mjs` too; SSE replaces `state.squads`. Check newly rendered UI. (evidence: #2083 review-1 b9776810c182, #2604 review-1 64c39efefda5)
- Use `limitedFetch` only for button-awaited `ui/app` requests; busy `/api/state` and `/api/ops` can exceed 15 s. (evidence: #2090 review-1 8469fa5b5f27)
- List new owner-local stand-in files and retention in `docs/stand-in.md` under 'Kept, on the owner's machine only'; adjust 'Not kept'. (evidence: #2174 review-2 f800b62d2ff7)
- Cap background model frequency and cases. Stop Work IQ jobs before the reserved daily `Purpose::StandIn` share. Let topic writes settle before `src/standin/going_live.rs` reruns. (evidence: #2174 review-1 13e7c9abed97, #2186 review-1 005ded2129d4)
- In `src/repo_connect.rs`, confirm displayed content or hash; commit only what the owner saw. Reject changed derived content or branch files. (evidence: #2173 review-1 030b5e332de2)
- Version chat-memory rebuilds and reject older receipt lookups; rebuilds reuse names like `i1`. Avoid rereading all turns on periodic `src/chats/memory/update.rs` rebuilds. (evidence: #2198 review-1 a47a445426e2, #3963 review-1 52838a4f1a6c)
- Use the folder's `repo-accounts.json` account for repo operations and the work repo's policy, not its tracker's. For shared trackers use the triage-named repo; skip ambiguous issues. (evidence: #2206 review-1 6d72f34c6b47, #2450 review-1 be7cf65b7cd8)
- In `src/agent/`, verify quota exemptions for follow-ups against peer-recorded branch or PR facts, never requester labels. (evidence: #2231 review-1 85cbf2a80266)
- Test reported-limit peer skips in `src/plan/` separately. Use unpredictable refusals like usage caps in `tests/ui.rs` and `tests/agents.rs`. (evidence: #2231 review-2 10df7a92980a)
- Guard all tracker writes, including `src/ui/checks.rs` and `tracker::open_for` callers, by run repo. In `src/tracker/guard.rs`, block/defer writes on empty `work_repositories`. (evidence: #2233 review-1 1fb2f4d6a3e4, #2233 review-2 4f76614b586e)
- In `src/agent/connections.rs`, reset drop/absence counts once a returned member holds the step a while; isolated sleeps mustn't restart long steps. (evidence: #2301 review-1 ce6641e49f2d)
- On `src/work_dir.rs` profile moves, update share paths in `src/workers.rs`. In `src/machine_link.rs`, honor process `PROOFKIN_HOME` for WSL Windows-home lookup. Use Unicode-safe Windows registry APIs, not `reg.exe`. (evidence: #2399 review-1 7084370be751)
- Use `crate::awake`, not `SystemTime`, in `src/run_ledger.rs` and `src/run_bottlenecks.rs` to exclude sleep from waits and model time. (evidence: #2407 review-1 0df675388bb9)
- Back `evidence/claims/` and `docs/` selection claims with code and a test distinguishing picks, or reword them; for security gaps, fix runtime, never weaken claims. (evidence: #2407 review-1 0df675388bb9, #2705 review-2 0c31e556a1e7)
- In `src/plan/waits.rs`, ignore comparison paths like 'as X already does', 'also' and plural 'do'. Run `cargo test --locked --lib plan::waits`. (evidence: #2440 check-1 47bcbc7d34ae, #2542 review-1 70dae533a894)
- Count all develop holds, including `src/ui/develop/holds.rs` merges, in `held()` (`src/develop.rs`); release on end, cancel, timeout, delete or auto-archive. Abort detached tasks on delete. (evidence: #2436 review-1 17cbe1ca6e31)
- Check `Event::new` `MAX_DRAFTED_CHARS` for event-only model input; put content first or offer a full-read tool. (evidence: #2436 review-1 17cbe1ca6e31)
- Align `src/llm/policy.rs` with `bridge/index.mjs` `commandRefusal`. Check whole commands for home access via directory changes, relative paths, `%HOMEPATH%`, `GetFolderPath`, `~` and wildcards. (evidence: #2441 review-1 96342d01d49b)
- In `src/plan/fan_in.rs`, skip covered patches only atop the current shared predecessor. In `src/worktree.rs`, treat `git apply --3way` deletions, renames and missing index paths as model conflicts. (evidence: #2461 review-1 6fa5f0ebe3ab)
- Make full step lists like `apply=` editable or read-only in every UI editor, including `ui/plan-builder.js` and `ui/plan-designer.js`. (evidence: #2461 review-1 6fa5f0ebe3ab)
- In `src/inbox/actions`, treat absent handlers as inactive; block draft sign-off and sending. Sync exact refusals in `tests/inbox.rs`, and `builtin.rs` handler and triage-kind lists in `src/inbox/actions/tests/assigned_work.rs`; run affected tests by name. (evidence: #2453 ci-1 1958a16c8d83, #3355 review-1 be4d7ad99e1f, #3355 ci-2 0f263b1cb808)
- In `src/inbox/actions`, redact all posted/saved model fields, even nested ones. Pass untrusted items' model text as data like `ItemText`, never owner instructions. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Charge daily caps like `max_reviews_per_day` before every model attempt. In `src/inbox/actions/engine.rs`, record failed GitHub reads, even 404/410, as failed runs and continue. (evidence: #2453 review-1 d32f0b5c6296, #2450 review-1 be7cf65b7cd8)
- Persist empty run fields as `Some(empty)`; legacy `None` restores holds. Find holds by audit step and PR; only `merge=hold` sets the audit run field. Test real create/end/resume, pre-resume releases and chains. (evidence: #2485 review-1 ac813387b61d)
- Fail Codex turns only on `turn.failed` in `bridge/index.mjs`; `error` can mean stream retry. In `src/llm/timing.rs`, close Copilot tools on attempt return; in `finish()`, keep pending retries, waits and rate-limit starts even without turns. (evidence: #2537 review-1 f9d18e7c0fa3)
- For `ui/app/` changes, sync and run Node tests `tests/develop.test.cjs`, `early_events.test.cjs`, `stream_delay.test.cjs`, `ui_reconnect.test.cjs` and `ui::a_sliced_app_js_function_calls_helpers_from_outside_its_slice`. (evidence: #2538 ci-1 50262277e23e, #3434 ci-1 5ced16fdb84c)
- After adding struct fields, update all `src/` and `tests/*.rs` literals; run `cargo clippy --all-targets`. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73, #2544 check-1 60e628de26be)
- Before acting on PR failures, require `ci_started` and no running non-Proofkin checks, not `ci_state` alone. For requested changes, check each reviewer's latest state; `reviewDecision` may be null. (evidence: #2538 review-1 6776d6971993, #3494 review-1 7bb4055d86cb)
- Block work sends to personal/unknown machines, including PR reviewers and approvers; keep work-folder labels through sign-offs and later steps. Run `check_clone` on Connect copies (`link_url_unchecked` bypasses it). Token repos may be work; MDM URLs alone don't prove management. (evidence: #2452 review-1 7d9d072d32be)
- In `src/devbox_wake.rs`, match MCP reads and fakes to pinned fields: `@microsoft/devbox-mcp` start IDs use `name`, not `operationId`. Make `pick_peer` side effects (`src/plan/routing.rs`) opt-in; read-only checks mustn't wake machines. (evidence: #2541 review-1 1d04416e754f)
- Sync `tests/*.test.cjs` and run their `tests/ui.rs` wrappers: image dialogs/`guardDialog`: `message_images`; confirm guards: `signoff_changes`; inbox scripts: `inbox-page`; plan-text options: `plan_suggest`; step cards: `step_activity`, `develop`, `review_redo`; plan title/priority: `plan_priority`. (evidence: #2542 ci-1 7c743954755c, #3349 ci-1 a071c35888db, #3354 ci-1 d0386701765c, #3524 ci-1 335dbec7ed47, #3599 ci-1 62a118a0a4ca, #4159 ci-1 70f40b74a641)
- In `src/fix_main.rs` and `src/fix_main/revert.rs`, retry transient post-draft GitHub reads or retain drafts through `TICK`, not `failed()`'s 30-minute `RETRY_MS`. (evidence: #2542 review-1 70dae533a894)
- In `src/inbox/actions/follows/listen.rs`, stop the whole `gh webhook forward` tree and await exit before replacement; `kill_on_drop` leaves duplicate hooks. (evidence: #2539 review-1 3161de3ddf26, #2801 review-1 c29d02ab2569)
- Align `bridge/index.mjs` `CLOSING` and `src/boundary.rs` `CLOSING_TAG`. Escape and test partial `external_content` closers even without `>`. (evidence: #2539 review-1 3161de3ddf26, #2791 review-1 81fad43f40b5)
- In `src/plan_draft.rs`, add text before check-and-retry, or recheck with parser trimming and limits. In `src/plan_draft/decisions.rs`, exempt or accept owner-requested `// decision:` changes. (evidence: #2539 review-1 3161de3ddf26, #2789 review-1 b4fdc432aa50)
- Document visible changes in matching `docs/` pages, `README.md` only for new areas. Use merged PRs, not `CHANGELOG.md`, for releases. Cite every source beside multi-issue/PR rule headings. (evidence: #2546 review-1 fa68ed858fb2, #2800 review-1 45f77986a7ba)
- Read `cache_warnings()` and other Worktree warnings everywhere, including all `Worktree::for_pull_request` callers. (evidence: #2546 review-1 fa68ed858fb2)
- Keep `e2e/ux/pages.mjs` and `e2e/tests/` locators unique. For `e2e/ux/rules.mjs` or message changes, sync `e2e/tests/self-test.spec.mjs` and `e2e/tests/dialog-contract.spec.mjs`. (evidence: #2581 ci-1 d99f310796d7, #2604 ci-1 1f1a1cfa0106)
- For dialog name, focus or announcement changes, update and run `node tests/standin_setup.test.cjs` and its `ui::` wrapper; sync `tests/dialogs.test.cjs`. Check `ui/standin.js` forms against `docs/ux-guidelines.md`. (evidence: #2604 ci-2 a05f2d289bf5, #3671 ci-1 f62db41956da)
- Sync parser header options, step kinds and one-line descriptions to `ui/plan-text.js`; run `the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes`. (evidence: #2616 ci-1 6abf5d924db9)
- Meet all closing-issue criteria despite narrower reviews; add required drafter checks in `src/plan/conventions.rs` and test named exceptions. (evidence: #2616 review-1 23f7c80f64c6)
- In `src/inbox/actions` and `src/ui/inbox.rs`, keep loaded handlers, allowlist, squads and catalog on read failure. Show redacted section errors, not empty data; allow independent fallback choices. (evidence: #2696 review-1 aec288e16fc5, #2696 review-2 1b89f789b0d9)
- Gate inbox Retry on saved proposal state and digest, not HTTP success; test failed Approve. Otherwise explain safe next steps. (evidence: #2696 review-1 aec288e16fc5)
- Publish fake-tool locks and stale-lock breakers atomically with owner via temp file and rename. Verify owner before unlinking; test delayed publishers. (evidence: #2707 review-1 356f8d4b41a6, #2707 review-2 fcb622f8a918)
- Detect Azure inbox reassignments from item revisions in `src/inbox/sources/azure.rs`. In `src/inbox/actions/rule_of_two.rs`, treat Plan as external mutation unless forced internal. (evidence: #2703 review-1 e73e5f57cdea, #2703 review-2 dd92e8e684db)
- In `src/hooks_check.rs`, block network and non-scratch writes for repo tools; refuse unenforceable runs except detection. Reject or rewrite paths starting with `-` before argv. (evidence: #2705 review-1 fd85f0696796, #2705 review-2 0c31e556a1e7)
- In `src/fix_main`, prefer small summaries to 100+ MiB archives; bound downloads and test oversized reports. Normalize line endings in `src/fix_main.rs` repo-text tests. (evidence: #2708 review-1 bd533a0eaf85, #3360 ci-1 73adc8e7faae)
- Give each pending work-starting UI POST a stable idempotency ID; renew on input change. (evidence: #2737 review-1 362786a3703e)
- Set `irreversible: true` for GitHub actions or notifications (UX rule 8). For Cancel-first dialogs, expect `#confirm-cancel` focus in `tests/*.cjs`; run affected `ui::` tests. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391, #2836 review-2 232705742d78)
- Show hosts on untrusted `ui/markdown.js` links, keeping trusted rendering; test `mdLink` and `chatRefs`. Sync Node assertions like `tests/inbox_back.test.cjs`. (evidence: #2738 review-1 cf46291ca185, #2738 ci-1 19581bbaee29)
- In `src/outbound.rs`, append ` (host)` when link text differs from its address. Treat `<image>` as `<img>`, strip blockquote `>` before HTML parsing and catch Azure `![alt](url =WxH)` even with empty alt. Test inline and block HTML. (evidence: #2791 review-1 81fad43f40b5)
- For `ui/standin.js`, sync `tests/standin.test.cjs` and run affected `tests/ui.rs` wrappers; Node needs section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- Apply replies only to acted-on state; in `ui/standin.js`, change focus only if still selected. Clear omitted `Entry` options but keep queue-only fields like `no_draft`. After `ui/app/` POSTs, focus the card if its button vanished. (evidence: #2794 review-1 3540996ab28c, #3350 review-1 2ad1403ff463)
- Use one setup-to-response deadline in `src/workiq/stdio.rs`. On write timeout kill and await CLI; on response timeout drop only the waiter. Cancel queued writes without partial lines. (evidence: #2793 review-1 01c95ca9e12d)
- Clear peer tool lists containing `Other`, including `src/tool_progress.rs` sources. Sync `tests/chat_workiq.test.cjs` and run its `tests/ui.rs` wrapper by name. (evidence: #2793 review-1 01c95ca9e12d, #2793 ci-1 9a1947745f48)
- In `src/github_events.rs`, match PR events by number, using head/branch only for unnumbered ones. Keep the short initial `pulls.poll()` and cache-invalidating wakes for every input. (evidence: #2801 review-1 c29d02ab2569)
- Match PR conditions on `proofkin/queue/**` pushes for required `windows.yml` jobs. Keep `ci.yml`'s `windows` call PR-only. (evidence: #2811 review-1 860430128066)
- In `src/agent/delegation.rs`, select only `LlmTask` peers for `send_task_with`. Persist restartable IDs before sending; resend identical requests on recovery. Replay cached results only for whole-task matches. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- Compare processes via `identity()`, not PID, in `src/agent/workspace.rs` and `tests/agents.rs`; Windows reuses PIDs. (evidence: #2837 ci-1 61e148cd4f79)
- Break multi-repo rank ties by creation time then issue number in `ui/app/60-workiq.js`, `ui/plan-tree.js` and `src/tracker/suggest.rs`. Match server patterns and limits when parsing squads, peers and `squad:folder`. (evidence: #2836 review-1 59a9f9ebbc5c)
- Clear terminal fields like `finished_ms` on return to Waiting. Acknowledge runner actions only after recheck/save; close requests atomically at scheduling end. Return 409 with reason for runnerless `src/ui/queued_resume.rs` checkpoints. (evidence: #3350 review-1 2ad1403ff463)
- In `src/ui/compress.rs`, weaken or vary strong ETags by encoding, sync conditional matching and retain `Vary: Accept-Encoding` on 304s. (evidence: #3349 review-1 0c2a932ba449)
- Defer head scripts using `document.body` in `e2e/tests/self-test.spec.mjs` fixtures. (evidence: #3349 review-1 0c2a932ba449)
- In `src/hook_setup.rs`, restore reachable base files before hooks: wrappers, env-prefixed scripts, TOML/JSON/JSONC lefthook files and globbed `extends`. Reject unresolved dependencies. (evidence: #3352 review-1 8bddd477da3a)
- After hooks in `src/hooks_check.rs`, sandbox Git or rebuild trusted metadata before host Git touches scratch. Keep empty hooks read-only. Hide daemon sockets and resolved targets. (evidence: #3352 review-1 8bddd477da3a, #3428 review-1 ce1b05c6eb3e)
- Prepend fake tools to test `PATH`; don't replace Unix dependencies like `cat`. (evidence: #3352 review-1 8bddd477da3a)
- In `e2e/perf`, verify the opened seed's ID and size before loads. In `measure.mjs`, propagate unavailable timings, never zero. Show uncapped heaviest stacks in reports and budget misses. (evidence: #3361 review-1 db8169ee48c1)
- Use `src/runs/index.rs` in-memory counts and summaries, not `RunRecord::list`. In `src/ui/runs.rs`, read checkpoints first or retry version changes; test finishing-run handoff. (evidence: #3356 review-1 d7903fee746c, #3435 review-1 5aabb3212b6c)
- Return all background-cached API fields initially with defaults and `state_at_ms: null`; bound refresh waits and serve the current snapshot. (evidence: #3356 review-2 9286cd4dd281)
- Allow generous response/startup waits in `tests/ui.rs` and `src/evidence.rs` for busy Windows; test that saved-state replies precede refresh, not timings. Gate strict Node timings on `PROOFKIN_STRICT_LOAD_BUDGET` (`tests/task-rows.test.cjs`). (evidence: #3356 check-1 c0b82ae0cc09, #3431 check-1 4bdcb151384a, #3560 ci-1 9516dcfdb982, #3560 review-4 885bfaec9888)
- Before timeout-only `GithubFailure` in `src/fix_main.rs`, check all attempts' job outcomes and timeout annotations; exclude human cancels. (evidence: #3360 review-1 fc845c56d629)
- Page all annotations in `scripts/ci_cancelled.py`; only `BlobNotFound`, 404 and 410 mean missing logs. Judge `windows.yml` and `ux.yml` cancellations per job; `always()` aggregates can fail on cancels. (evidence: #3360 review-1 fc845c56d629)
- Use `git diff --name-only --no-renames` in `src/check_scope.rs` to expose deleted paths. (evidence: #3354 review-1 62e62058bc2d)
- Pair `min-height` with `flex: none` in `ui/app.css` scrolling columns. Keep errors and `.develop-status` visible; uncap `.image-attach` during `.attach-pick` and raise composer cap. Test `scrollHeight <= clientHeight`, not `toBeInViewport`. (evidence: #3355 review-2 fc2f2243cf6e, #3991 review-1 db1a2dff540e)
- Bind `src/plan/owner_merge.rs` protected-file approval to the full patch hash, else head, base branch and base commit. Deduplicate by all four in `src/plan/controls.rs`. (evidence: #3353 review-1 178b103a9f5c, #3432 review-1 39f7ec033e28)
- Reload the profile for `src/ui/` owner checks; use the current GitHub account, not startup state. (evidence: #3353 review-1 178b103a9f5c)
- Keep shared `ui/app/` state in functions like `live()`, not top-level `let`; `tests/app-loader.cjs` runs only function declarations. Test loader changes in `tests/app-loader.test.cjs` with bare `loadApp({})` and a test-owned redeclaration. (evidence: #3426 review-1 bf4e32f14c1d, #3992 ci-2 766ae58bafb0)
- Gate Linux-only `os: unix` tests with `#[cfg(unix)]`; skip elsewhere for `scripts/evidence.py`. Give `ci.yml` Bubblewrap, writable runtime folders and listeners; allow sandbox skips only locally. (evidence: #3428 review-1 ce1b05c6eb3e)
- In `src/llm/policy.rs` and doctor, canonicalize programs before parent checks and home paths before grants, never via textual `..` stripping or `symlink_metadata`. Preserve quotes in `check_command`; test a spaced home. (evidence: #3429 review-1 689c24c358c9)
- In `src/plan/merges.rs`, recheck `has_turn`, `unless_stopped` and `may_merge` just before merging. Recheck GitHub holds periodically even on unchanged heads; retry failed writes like `unresolve_thread`. (evidence: #3427 review-1 e0b09b173dad)
- Trust hidden GitHub Proofkin markers only from writers verified by `Author::counts` or `collaborator_can_write`; markers are copyable. (evidence: #3427 review-2 44d1feeef2b2)
- In `src/agent/pull_rounds.rs`, defer review check timeouts on every rerun, including `check_clean_merge` and early `deps` returns, unless output shows an earlier Cargo failure. Keep CI-fix strict. (evidence: #3431 review-1 63d9b5655176)
- Use the release/draft per-agent lock for deletes and moves in `src/factory/store.rs`. Sync every accepted request shape to `docs/agent-factory/spec/openapi.json`. (evidence: #3430 review-1 d893c2f01b22)
- Start housekeeping at owner startup (`src/main/agent.rs`), not only `ui::start`, to cover non-`--ui` profiles. Signal deletions durably to pages. (evidence: #3430 review-1 d893c2f01b22)
- Treat blank successful `gh` bodies as unreadable JSON in `src/tracker/api.rs`; test empty/truncated replies. On exhausted merge retries, keep PRs queued with a GitHub wait, not `Waiting::Person`. (evidence: #3433 review-1 1bc22d4cf129)
- In `src/github/pull_requests.rs`, pin head, base branch and commit around file and `baseRefChanges` reads for base-dependent checks; compare API caps at 300 files. (evidence: #3432 review-1 39f7ec033e28)
- For `src/plan/merges.rs` queue or owner-merge changes, run `pull_reviews` test `a_pull_request_its_owner_merged_while_the_boss_checks_it_leaves_no_note`. (evidence: #3432 ci-1 a7bd359b7000)
- In `ui/app/10-core.js` and `src/ui/versioned.rs`, accept only newer replies and cache-`since` matching deltas. Keep versions monotonic across restarts; retry event reads with bounded backoff. (evidence: #3434 review-1 7a7e5723e863)
- Check automatic loads including `ui/app/70-live.js` events and `loadState` before documenting card reads in `docs/web-ui.md`. (evidence: #3434 review-2 315ce5acc16d)
- Serialize gathering, tending and Decline in `src/repo_lessons/proposals.rs` per repository, not globally. In `src/ui/repo_lessons.rs`, reserve before spawning timer work; release afterward. (evidence: #3494 review-1 7bb4055d86cb, #4168 review-2 92b4cb16e2a7, #4168 review-3 b1b8dd6632de)
- Check `carry_round` support (review and CI-fix only) before cancelling to move a step. Call `start_log` with the round name even without model attempts. (evidence: #3493 review-1 3d4883acb079)
- Retry unreadable saved attempt counts in `src/agent/ci_start.rs`; never assume zero. Allow only explicit owner requests meanwhile. (evidence: #3493 review-1 3d4883acb079)
- Restart `src/ui/pages.rs` pagination on lost anchors, never guess. In `ui/inbox.js`, send find text and filter chips with every page and summary request; reset cursor on changes. (evidence: #3492 review-1 756778752583, #3504 review-2 275989d31253, #3504 review-3 3334f300d015)
- Check collection versions before merging `ui/inbox.js` or `ui/standin.js` pages; retry stale ones. Discard item replies after live removal. Inbox `revision` alone misses triage and grading changes. (evidence: #3504 review-1 e8bf5560fe77, #3559 review-1 868a45554818)
- Avoid serial `CARGO_BUILD_JOBS` in `.github/workflows/ci.yml`; it wastes the four-core runner. (evidence: #3525 review-1 d2f241d29084)
- Keep `failure`, `waits`, `model`, `effort`, `not_affected` and short `reason` in `src/ui/live.rs` summaries; fetch `output` via `GET /api/tasks/{id}`. (evidence: #3524 review-1 54fae2bccb40, #3524 review-2 fee84d042670)
- Audit whole-list users on pagination, including `stepRetryChoice` in `ui/app/25-first-steps.js` and `runStatsSaved` in `ui/app/30-squads.js`. (evidence: #3524 review-1 54fae2bccb40)
- Reload Settings on input changes, including `inbox-repos` on `repo-accounts`; recheck branches on timers/reconnect. In `ui/app/35-plan-settings.js`, overlay only current-load saves. (evidence: #3544 review-1 c3dfecd04ac2)
- For `ui/app/55-github.js` near `github = answer;` or `renderDepsRepos()`, sync `tests/settings.test.cjs`; for `ui/app/` page-load, idle, live-event or reconnect reads, sync `tests/live_volume.test.cjs` and check `tests/session_start.test.cjs`. Run all their `tests/ui.rs` wrappers. (evidence: #3544 ci-1 c7e21b33735a, #3671 ci-2 b5a364683f9f, #4151 ci-1 18d6e10f27e8)
- Sync first-view API loads at both scales in `tests/load-budget.test.cjs` and rendering in `tests/perf-page.cjs` and `tests/inbox-rows.test.cjs`; run `ui::the_first_view_keeps_its` tests. (evidence: #3545 ci-2 53123d4c9b35, #3993 ci-2 0576bce239f4)
- Before inbox deletion, stop or await all work by request ID across answers and revisions, even model-waiting handlers without saved runs. (evidence: #3545 review-1 0297af915618)
- Batch `ui/inbox.js` calls by `MAX_BULK`; keep failed IDs for retry and Undo. After actions, remove filtered-out rows and refresh totals without scanning all pages. (evidence: #3545 review-1 0297af915618, #3559 review-1 868a45554818)
- In `src/schedule.rs`, require a persisted running marker before start; keep the checkpoint link until the result is recorded. (evidence: #3789 review-2 ec7a6c3f7f35)
- Render closed `ui/inbox.js` `<details>` on `toggle`, page by page. Derive IDs, counts and find matches from data, not mounted rows. (evidence: #3560 review-3 98ed846b280b, #3560 review-4 885bfaec9888)
- In `src/factory/`, reserve before snapshots or validate under lock; release on failure. All draft writers must check and take reservations atomically with commit under one lock. Finalize all `src/ui/factory.rs` tasks, even errors and orphan cancels: clear markers, publish terminal events, retry lock timeouts without losing results. (evidence: #3598 review-1 b2d3d2d4aec3)
- Track all fields, including selects and checkboxes, in `ui/app/10-core.js` unsaved guards. Clear on programmatic resets like `endSkillEdit`; allow opt-outs. (evidence: #3599 review-1 7813a145b682)
- Ground stand-in answers only in owner sources (`docs/trust.md`); if only asker attachments answer, take a message. Test that `StayQuiet` ignores off-topic questions even if attachments name a topic. (evidence: #3597 review-1 7bc35b2f73a1, #3597 review-2 1dfa19bd0ebe)
- Match `src/attachments/m365.rs` to `src/workiq/content.rs`: null/empty `sensitivityLabel` is `unlabeled`; missing is refused `unknown`. Test both. (evidence: #3597 review-2 1dfa19bd0ebe)
- When tightening `src/factory/release.rs` `release::load`, keep old records in `catalog::to_evaluate` and `catalog::pending` for replacement; block approval and rejection in `answer`. (evidence: #3651 review-1 a8090564b310)
- Never hide Add a topic or links solely on `possible_never` in `src/standin/missing.rs`; test ordinary questions using words like private or raise. (evidence: #3649 review-1 26125f653d42)
- Check metadata before every checkout read, including in `src/repository_skills.rs`; reject files over twice the limit (CRLF can double size). (evidence: #3672 review-1 350b914e3078)
- Keep writer restrictions across all `src/pulls/ci/comments.rs` CI-fix rounds. Only 'wait for main' may expire on taking newer main. (evidence: #3673 review-1 6e151d091ff6)
- In `src/pulls/ci.rs`, treat unparsed failures like TAP `not ok` as unknown against main. Normalize Cargo and `TEST FAILED lib::...` names. Rerun a `timeout-minutes` hit once free, then blame the change and send logs to CI fix. (evidence: #3673 review-2 14ade52c8c44, #3968 review-1 5b11588eb318)
- Poll PR heads waiting for main and allow base updates even after model rounds expire. Check `can_fix_ci` callers so retries resume when main recovers. (evidence: #3673 review-2 14ade52c8c44)
- For `ui/app/` answer links, load history to find and focus the question. In `ui/app/23-chat-memory.js`, judge panel openness by visibility, not data. (evidence: #3963 review-1 52838a4f1a6c)
- Set `RunPauses::set_keep` before `spawn_plan` exposes controls, or reject wait changes until then. In `src/ui/plan_controls.rs`, checkpoint wait changes with ordered audit events; replay unpublished ones on restart. Read saved runs outside `starting`, then lock, re-fetch control and recheck dependencies. (evidence: #3967 review-1 a2233de72a74)
- In `src/fix_main/placing.rs`, check targets with effective settings, preserving plan text; place predecessors first or reconcile so reviewers differ from authors in any text order. Ignore temporary load for lasting fallbacks; wait at runtime. Skip paused peers and exclude kept-off members from `src/plan/placement.rs` alternatives. (evidence: #3969 review-1 92ee3b2a599b)
- For drafted timeout changes, including conventions and fan-in, run lib test `a_drafted_fan_in_step_gets_the_conventions_timeout`. (evidence: #3940 ci-1 aa919874180c)
- In `src/runs.rs`, keep ship claims `Pending` during CI waits after opening-check timeouts; never prove on failure or unmerged closure. Identify claims by test coverage, not check names. (evidence: #3971 review-1 2f9d21eba7c3)
- Persist PR opening results like `open_on_latest_base` timeouts in `src/agent/pull_requests.rs` updates; test worker restart. In `ui/plan-graph.js`, pass `t.progress.opening_warning` through `fromTasks`; hide dedup-only `t.note`; test in `tests/plan_graph.test.cjs`. (evidence: #3971 review-1 2f9d21eba7c3)
- Load Windows DLLs like `icu.dll` dynamically; return `None` if missing. Don't infer IANA names from `TZ` syntax; POSIX `UTC-2` reverses offsets. (evidence: #3993 review-1 b8788d961309)
- Downgrade only scheduling uncertainty from eligible offline allowlisted peers in `src/plan/checking.rs` branch routes and `src/ui/ops.rs` `tracker_repo_unknown`. (evidence: #3993 review-1 b8788d961309)
- Compare Playwright layout measurements in one `evaluate`; live updates shift `boundingBox()`. Install Playwright in `e2e/` for `tests/composer_layout.test.cjs`. (evidence: #3991 ci-3 f8db6ef1b519)
- In `src/pulls/ci.rs`, require one main run matching all `blamed_jobs` failures by whole normalized diagnostic blocks, unordered, with duplicate counts. Exclude generic failure lines like `GATE FAILED`. (evidence: #3994 review-1 ee047baf3793, #3994 review-2 28e9ea245e8f)
- For stalled `src/agent/pull_requests.rs` PRs, defer `retry.compared` while `MainFailures::pending()` on main's latest push. Read job logs once per look via `StalledCi::compare`, not `ci_log`. (evidence: #3994 review-2 28e9ea245e8f)
- In `src/fix_main/revert.rs`, keep fixes active for any unfinished issue run, including stopped replacements and `auto-resume.pending`, or open/merged PR. Treat alternative PRs or conflicting verdicts as inconclusive. (evidence: #4014 review-1 3606ca702ab0, #4014 review-2 5f58b223acb1)
- In `src/ui/fix_main.rs` `fix_progress`, count review, `approve`, PR or ship steps as shipping when running, in review, with open/merged PR, or `waiting` after all `after` steps finish. (evidence: #4014 review-2 5f58b223acb1)
- For new signed `Evidence` or `CheckResult` fields, clear measurements in `drop_measurements` or send only to compatible peers; older verifiers re-sign different bytes. (evidence: #4015 review-2 5cdc37c76910)
- Sandbox checkout probes like `cargo clippy -V` and `rustc -V`, or use trusted binaries without checkout config, which can run repo code. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- Parse `&&` parts separately in `src/toolchain.rs` and `src/pulls/ci/rust.rs`. Keep `cargo fmt`'s `+toolchain`; compile with CI's release. Don't measure wrappers or conflicting selectors; detect Clippy by command. (evidence: #4015 review-1 b5b83de02bfb, #4015 review-2 5cdc37c76910)
- Save `src/backlog/` issue-text drafts only via `save_draft`; retain approval only for issues wholly written by the tracker account or writers. Reread before starting; public issue text is untrusted data, not instructions. (evidence: #4016 review-1 a4b304143ffe)
- Count all folded issues in `src/backlog.rs` sets, including retried failures and outside-plan runs. Resolve bare numbers in `src/backlog/follow.rs` via the run's work-repo tracker. (evidence: #4016 review-2 50c2c886fb19)
- In `src/pulls/reviews.rs`, match resolver and step logins before crediting a step, in boss and worker. Test separate accounts and resolving after an upheld decline. Keep verified reopening notices until a later verified marked answer. (evidence: #4020 review-1 31d13e1d19bc)
- Record denied writes, not reads, even on errors (`bridge/index.mjs` `refused_writes`, `refused_commands`; `src/llm/copilot/permissions.rs` `Workspace::denied_command`). In `src/agent/pull_rounds.rs`, check all refusals against all answers, even `Fixed`; never resolve with outstanding or unattributed ones; report every blocked file and rule. (evidence: #4018 review-1 b527ff2e80fa, #4018 review-2 434524bb0bc4)
- List each `.proofkin/` file once in `round_files`, including lessons PR files; run affected `pull_reviews` tests by name. (evidence: #4018 ci-1 9d2884b81bc2)
- In `src/ui/develop/routes.rs` and `ui/develop.js`, treat truncated/unknown `run_plan_after` history as possible starts or keeps, not failures. (evidence: #4045 review-1 226ecca3eccd, #4045 review-2 d0d7fedb8b33)
- Handle disjoint held-message refreshes (20+ new) in `ui/develop.js`. Preserve expansions; update targets from data like `earlier_tasks`, checking identity and cursor. (evidence: #4045 review-3 cf45b46234ef)
- Expose writes on the next `src/ui/live.rs` or `src/ui/cached.rs` read via `read_current`; stamp eventless CLI trust-list or knowledge edits. (evidence: #3992 ci-1 497cb21183d0, #3992 review-3 bb78c1b8e279)
- Store `shared.port` before `tunnel::resume` in `src/ui.rs`, or restart breaks remote hosting. (evidence: #3992 review-2 11567dc15fec)
- In `src/ui/plan_runs.rs`, rebuild missing checkpoint siblings before finished states; restore all fields, including `issue` and `plan_issue`. (evidence: #4053 review-1 26e49c9a9698)
- In `ui/app/40-schedules.js`, merge saves immediately; don't infer freshness from start order. Merge only unchanged `scheduleParts()`. Skip drawing for pending follow-ups at most once in a row. Keep `time_zone.offsets` with its rows. (evidence: #4053 review-2 f9031fbd60b6, #4054 review-1 6b19f8ab175c, #4054 review-3 66d675d2f57d)
- Compare `ui/app/` cold-load misses with recent main runs on the same fixture; 10x `GET /api/state` is noisy and warn-only (`e2e/perf/budgets.json`). (evidence: #4054 ci-1 e481208eca82, #4054 review-2 97726a8a203e)
- In `e2e/perf/report.mjs`, limit warn-only `fixture_modes` to slow timings. Fail `perf` on missing, failed (`e.failure`) or pending (`e.pending_ms`) answers; test each. (evidence: #4162 review-1 89900f9f8384)
- Pass required approval explanations as request arguments like `run_plan`'s `note` (`Approval.why`); `Message::asking` shows only change summaries. (evidence: #4160 review-1 aa747c130787)
- Show `Conventions::parse` `skipped` keys as well as `Err` in all readers, including `src/pulls/round_model.rs` and `src/ui.rs`. (evidence: #4158 review-1 7ff585fb92c8)
- Stamp all `src/ui/playbooks.rs` listing inputs, including the active factory release manifest and files. Never rely solely on `(modified, len)` in nonexpiring caches. (evidence: #4151 review-1 94588ace6bac, #4151 review-2 d26708488b5d)
- Before owner-triggered `ui/app/` reads, remove the `currentLoad().reads` entry so `api()` won't reuse stale replies; test during a load. (evidence: #4151 review-1 94588ace6bac)
- In `ui/start.js`, write to current nodes after awaits; after `startRender()` restores typed values, recompute field-dependent warnings like folder replacement. Test a redraw after changing the name to an existing folder's. On Connect close, focus the next step if the opener vanished. (evidence: #4165 review-1 320588ac1ebd, #4165 review-3 cd0835c6f948, #4649 review-1 e07f708dd1ed)
- Match `repo_connect` prechecks in `src/start.rs`: lowercase host, exact `RepoRef` lookup. Before submitting `ui/repo-connect.js`, await the pending lookup or forward its inputs; newer lookups can change the account. (evidence: #4165 review-2 6506d0de62a8, #4165 review-3 cd0835c6f948, #4165 review-1 320588ac1ebd)
- In `src/plan_draft/maps.rs`, quote and escape paths and folder names with controls, `hidden::is_format`, backslashes, double quotes or trailing whitespace before wrapping. (evidence: #4164 review-1 3ef41a90584d, #4164 review-3 e8e92ffb2e46, #4164 review-4 8c828ff37739)
- Cap total drafting map size, not just per repo; exclude other projects. Even in folded folders, list goal- or issue-named paths tracked at the drafted commit, never guesses. (evidence: #4164 review-2 09cd566847b2, #4164 review-4 8c828ff37739)
- Put new claims in new `evidence/claims/<issue>-<name>.json` files; edit others only to change existing claims. (evidence: #4159 review-1 5800984c2032)
- In `src/resume.rs` `resume::mark`, inherit `progress.schedule` when absent so retries stay in schedule filters. Never copy the scheduler launch link. (evidence: #4173 review-1 0ff708fda3ad)
- After card removal with active `ui/app/` find, refresh find first, then focus the nearest match by old position, skipping `.pane-find-miss`; fall back to the heading. (evidence: #4173 review-1 0ff708fda3ad)
- Before clearing legacy fields like `src/schedule.rs` `last_run_id`, migrate ID, start time and status into replacement history like `recent_runs`; older records load with empty lists. (evidence: #4173 review-2 275755818b55)
- For blocking UI work under process-wide permits like `src/ui/runs.rs`, stop dispatch on disconnect; keep permits until active workers finish. (evidence: #4166 review-1 6c7778f561c0)
- During work-starting POSTs like `ui/resume.js`, disable all submitted fields, including late ones; re-enable only on failure with a valid preview. Announce background-added controls without moving focus. (evidence: #4166 review-1 6c7778f561c0)
- In `src/plan/escalation.rs` and `src/resume.rs`, resolve preview models like `Plan::prepare` (step, plan, agent, peer; effort, suffixes); build candidates from the prepared plan. Count paused code-model members, letting placement wait; move unpinned fan-in to eligible members; same-peer PR branches aren't strict pins. (evidence: #4169 review-1 f52b06bfaa72, #4169 review-3 1276dc2e0d22)
- In `src/agent/pull_requests.rs`, keep accepted Retry pending until round start; every exit after `ci_retry.take` must start a round, keep the ask or explain. Persist numbered asks in `src/pulls/retry.rs` until acknowledged, even across restarts. (evidence: #4174 review-1 a3da81dfd0ba, #4174 review-3 5dfc6d7ed16a, #4178 review-1 29375eb34132)
- Persist pending CI-fix continuation (`RetryRound`, batch-split state) in round comments; on restart or set-aside, restore it and reset `poll_after`. (evidence: #4174 review-1 a3da81dfd0ba, #4174 review-2 fc374585c22a)
- When gating on new progress fields like `retry_state`, keep legacy behavior only for positively identified old workers, not merely missing fields. (evidence: #4174 review-2 fc374585c22a)
- Recover lost-reply PRs in `src/repo_lessons/compaction.rs` only for the persisted attempt: prefer its branch, require `repo.branch` base and settle closed/merged results before redrafting. (evidence: #4168 review-1 8050a60de3ea, #4168 review-2 92b4cb16e2a7, #4168 review-3 b1b8dd6632de)
- Before gathering/fitting in `src/repo_lessons`, settle pending compactions and check for any open one, even foreign or unrecorded. Hold lessons rather than refuse them against a full skill. (evidence: #4168 review-1 8050a60de3ea, #4168 review-3 b1b8dd6632de)
- In `src/plan_draft/kept_parts.rs`, missing `timeout=` exceeds any finite limit; model defaults don't bound `attempts=` or check waits. Stop removal verbs at keep or negated clauses; test mixed step, claim and wait lists. (evidence: #4175 review-1 20d38018a52c, #4175 review-3 0fd138edcbb5)
- Use owner note plus answered questions in revision prompts, dropped-parts exemptions and `ui/app/45-playbooks.js` rechecks; recheck losses against the edited plan. (evidence: #4175 review-1 20d38018a52c, #4175 review-2 aec5ec39b513, #4175 review-4 c0c483e8f6f3)
- In `src/plan/running.rs` and `ui/app/25-first-steps.js`, hide only old placement/takeover notes, not completion warnings or current failures. Restore capability warnings on rejoin. Hide rejected pushes only after a new head. (evidence: #4170 review-2 761e6094b347, #4170 review-3 0b839cecdbab, #4170 review-1 85dbdc77cdf9)
- Before Mark handled replies in `src/pulls/retry.rs`, stop the batch if owner-seen comments, thread IDs or head changed. (evidence: #4170 review-1 85dbdc77cdf9, #4170 review-2 761e6094b347)
- In `src/agent/pull_rounds.rs`, pass expected base to the final `CiComments::read` before merge-only pushes; test retargeting then. Keep checked CI-fix commits across deferrals; push or hand over on another `CommentStop`. (evidence: #4179 review-1 d0947d798fab, #4179 review-3 424472c4ffd3)
- Show unpushed changed-comment CI-fix stops as waiting for a person, to allow Retry. Count all post-change pushes except the first (`ci_free_push_used`). (evidence: #4179 review-2 ac4bb7476573)
- In `src/fix_main/github.rs`, page completed push runs to the latest non-cancelled one or exhaustion. Test 20+ newer cancellations. (evidence: #4178 review-1 29375eb34132, #4178 review-3 910daa0e2a8e)
- In `src/agent/pull_rounds.rs`, recheck saved main waits after slot acquisition, before branch update. On refusal/failure, keep the wait despite `retry.done` or a green unchanged-head rerun. (evidence: #4178 review-2 47f0958cefef)
- Before waiting for an offline branch holder or remaking (`src/plan/checking.rs`, `running.rs`, `remakes.rs`), check managed-machine, ownership and content-grant eligibility via live membership and `sent_labels`, not just `result_labels`. (evidence: #4180 review-1 b64a1b1868c4, #4180 review-3 8bfa51fa9c7d, #4180 review-4 b708e20a3fa7)
- In `src/plan/holder_waits.rs`, time from the holder's latest departure, else wait start; test a second drop between polls and connected upgrading holders. Give self-ending waits their own status, grouping and progress, not `PeerPaused`; warn once, on give-up. (evidence: #4180 review-2 1114b5aa4ad9, #4180 review-3 8bfa51fa9c7d, #4180 review-1 b64a1b1868c4)
- In `e2e/perf/perf.spec.mjs`, start refresh-wait reads mid-refresh; after five tries, warn as not measured. Subtract waits from one budget only if another judges them. (evidence: #4266 review-1 1944aba05a2e)
- Refresh Connect copies (`src/github/clones.rs`) before every conventions read: offline `schedule add`, idle refresh, scheduled starts, resumes. Select by project repositories, not folder names. (evidence: #4451 review-1 1c6a165c961b, #4451 review-2 ff19397e5d17)
- Report repositories with unread or omitted conventions in plan checks and runs too. Filter omissions by repository in `Linked::within` (`src/plan/conventions.rs`); include host in clone and Connect-copy lookups. (evidence: #4451 review-1 1c6a165c961b, #4451 review-2 ff19397e5d17)
- In `src/ui/`, record the signed-in account as actor, not `you` or headers like `X-Proofkin-From`; call client-supplied origins reported, not verified. (evidence: #4452 review-1 eea07e844ddc, #4452 review-2 d3dd7566f8c7)
- Clear pending audit records only after `AuditLog::try_append` succeeds, live or in recovery. On replay, deduplicate only the append; still publish activity. (evidence: #4452 review-3 17c74c2f4143)
- For new audit kinds or sources, add a `ui/pane-pages.js` filter chip and map actors in `AuditRecord::by()` (`src/audit/search.rs`) and `asker` (`src/audit_export.rs`), even for resumed runs. (evidence: #4452 review-2 d3dd7566f8c7)
- In `src/ui/ops.rs` and `src/plan_draft.rs`, check Stop before every model call, including retries and the gaps pass; make `executor_for` startup cancellable with cleanup. Test Stop during answer checking. (evidence: #4454 review-1 10ed7d8d01f5)
- In `src/factory/draft.rs`, pass authorized effort unchanged through validation; fit it to the model only at the provider boundary and report the effort used. (evidence: #4454 review-1 10ed7d8d01f5)
- In `ui/app/45-playbooks.js`, load defaults before enabling Draft plan; reload on policy changes. Use the effective drafting model for display and `/api/images/takes`. (evidence: #4454 review-2 cbe5f378a2f1)
- In `src/agent/tasks.rs`, check workers' copied MCP grants (servers, tools, `changes`, peers) against the owner's current offer, and again after queued tasks get slots, before sessions open. (evidence: #4446 review-1 27d0c6b7ef84, #4446 review-2 448defbaaa07, #4446 review-3 472d409c162b)
- In `src/workers/skills.rs`, filter worker skills by task requester, not just `Private`, before adding their text. (evidence: #4446 review-4 7080ba1486a2)
- In `ui/workers.js`, compare Edit's MCP choices with a dialog-open snapshot updated by what successful saves sent, not live offers. Call servers not offered only if `mcp_gone.all`; `workerServerGone()` includes partial loss. Show lost tools or permissions separately; test in `tests/worker_folders.test.cjs`. (evidence: #4446 review-2 448defbaaa07, #4446 review-3 472d409c162b, #4649 review-1 e07f708dd1ed)
- For work-queuing `ui/app/` POSTs, treat dropped connections as unknown, not failed. Judge 202 by status via `answered`; bound body reads. Test rejected fetches and rejected or stalled bodies. (evidence: #4475 review-1 6a0f60aa3414, #4475 review-2 523904a23f67, #4475 review-3 ee6a05d0c685)
- In `ui/app/25-first-steps.js`, keep pending retry messages when redraws bring `retry: null` but unchanged step status and times; test it. (evidence: #4475 review-3 ee6a05d0c685)
- When requests can join taken work, as in `src/plan/retry_now.rs`, record each request's take or join time. Test logged time order when joining after the take. (evidence: #4475 review-2 523904a23f67)
- In `src/llm/policy.rs` and `src/llm/policy/patterns.rs`, exempt only search patterns, never file arguments, from path checks; test quoted `..` paths leaving the workspace. (evidence: #4478 review-1 a2c32b3da0b6)
- Before a same-peer restart, await provider teardown outside `serve_task`'s cancellable body; treat timeouts, pauses and closed replies in `src/llm/bridge.rs` as unconfirmed. Gate on peer version. (evidence: #4453 review-1 404676b23af9, #4453 review-2 60cac0a905ac, #4453 review-3 4766021c7d38)
- In `src/plan/step_clock.rs`, deduct each sleep once across boss and peer, keyed to reporter generation, not `Progress.attempt`; detect sleep before publishing activity. Test late `slept_secs` and paused steps. (evidence: #4453 review-1 404676b23af9, #4453 review-2 60cac0a905ac)
- When `src/agent/tasks.rs` changes which tasks get activity reporters, sync fake-model assertions in `tests/agents.rs` and `tests/deploy.rs`. (evidence: #4453 ci-1 f998821c21ef, #4453 review-4 c36d38615db8)
- For issue-link or `track:` changes in `src/plan.rs` or `src/plan/managed.rs`, check GitHub Enterprise hosts too; sync and run affected `tests/plan_draft.rs`. (evidence: #4458 ci-1 40918357cf2c)
- Before `docs/` blames GitHub for a limit, check whether other code reads that data (e.g. `src/fix_main/github.rs`); if so, call it Proofkin's restriction. (evidence: #4595 review-1 15eb4804e70a)
- In `src/llm/copilot.rs`, redact output before tail cuts, carrying state across reads for split tokens and key blocks. Keep bounded, redacted ends of overlong lines. Test each. (evidence: #4589 review-2 a9c8fbd5c1b1)
- In `src/llm/copilot.rs`, `detailedContent` past about 20 KB is partial; read the end from `Saved to:` files after verifying session ownership and rejecting symlinks atomically. Test forged notes; skip the read after known success. Keep background tails across reads. (evidence: #4589 review-1 42fcda36986b, #4589 review-3 73eafe29b849)
- In `src/plan_draft/scheduled.rs`, treat goals as schedule plans only on clear evidence the plan itself recurs; wrong guesses drop claims and sign-offs. Test code goals mentioning recurrence. (evidence: #4596 review-1 0a14fa9852a6)
- In `src/ui/schedules.rs`, require sign-off confirmation only if the resolved plan differs from `current.plan`; test a time-only PUT. (evidence: #4596 review-1 0a14fa9852a6)
- In `ui/develop.js`, set `chose` when the owner picks or accepts an offer like `Use it`, not on automatic picks; keep it across project changes. Don't auto-switch Runs on while local is ready with unknown folders, even with a peer selected. Test late GitHub and folder replies. (evidence: #4597 review-1 274e2df46b43, #4597 review-2 90a6e0a9c5c4)
- Add page state newly read by `developPickProject()` or its helpers (e.g. `sandbox.github`) to the `tests/project_form.test.cjs` sandbox; run it with `node`. (evidence: #4597 review-3 4d2bcdefa9e5)
- In `src/repo_lessons/repair.rs`, save validated head and scope atomically with every ended-round transition, not from pre-await snapshots. Keep old scope for running or rejoined rounds. Test rounds ending during readiness checks. (evidence: #4598 review-1 3f5b18f1a614, #4598 review-2 676ed4243d1b, #4598 review-3 283b7171c0e8)
- In `src/repo_lessons/merge.rs`, accept in-scope owner pushes after repair ends, in `Waiting` backoff or person blocks; judge ancestry and scope from the round's reported head. Test a manual fix after a backoff poll. (evidence: #4598 review-1 3f5b18f1a614)
- In `tests/ci_fast_path.rs`, assert required tests by name. Sync cases, including docs only, with `ci.yml`/`windows.yml` conditions; run `both_windows_entry_points_run_only_the_skill_tests_for_a_skills_only_pull_request`. (evidence: #4601 review-2 12fade9e7fa9, #4601 ci-2 454d07a8f28f)
- For new settings addresses like `#settings/standin/standin`, update every hash parser, including `standinAddress` and `standinFollow` in `ui/standin.js`; test that selecting an item updates the URL. (evidence: #4644 review-1 870c58d9252e)
- In `src/pulls/reviews.rs`, hold writer-adopted bot threads for a person if non-writers or unchosen writers commented; skip bots, as `hold_others()` does. Test each commenter kind. (evidence: #4600 review-1 7e48a4baa32f)
- In `src/pulls/reviews.rs`, share one newer-writer rule across worker rounds, boss reopening and declines. Later bot comments mustn't reopen adopted threads or hide declines; later non-writer comments void declines. Test trailing bot comments. (evidence: #4600 review-1 7e48a4baa32f, #4600 review-2 ccfeca3eb909)
- In `src/pulls/retry.rs`, if a note posts but the round request fails, save posted state under a stable request ID so retries never repost; don't infer it from the thread. Test a round answering in between. (evidence: #4600 review-1 7e48a4baa32f)
- On every `ui/` dialog close, including replaced openers and early returns, refocus existing openers with `focus({ preventScroll: true })`; scroll only to new cards. Test Save and Cancel with a clipped opener. (evidence: #4642 review-1 a8a495adfa11, #4642 review-2 426ea36072eb, #4642 review-3 81848fd0a39c)
- In `e2e/tests/` no-movement checks, await input delivery and rendering or scroll completion, not sleeps or equal samples. (evidence: #4642 review-2 426ea36072eb)
- Make each `e2e/tests/` case for shared `ui/app.css` rules fail without the rule, using inputs not already blocked by the browser or dialog. For layout stability, also measure stuck sticky and fixed elements. (evidence: #4642 review-3 81848fd0a39c, #4642 review-1 a8a495adfa11)
- In `src/ui/documents.rs`, never recompute a listed path's repository on open; keep the listing's folder-to-host map or answer `LIST_AGAIN`. Test removing a same-named repository on another host. (evidence: #4650 review-1 73ae46b18df9)
- In `ui/task-groups.js`, judge started only by persisted `card.ran` or `card.attempt`, never sent time or failed status; set it for PR steps and team drafts too. Test resumes of runs cancelled while queued or failed before dispatch. (evidence: #4651 review-1 4e62a8e2d2da, #4651 review-2 8eb187f1e34e, #4651 review-3 5ae41ee363eb)
- For `ui/task-groups.js` groups, match every wait state to the server's chip and `ui/app/25-first-steps.js` wording: `reconnecting` isn't running; unsent `waiting: signoff` needs the owner. Test group and wording together. (evidence: #4651 review-2 8eb187f1e34e, #4651 review-3 5ae41ee363eb, #4651 review-4 198ce8541828)
- Before showing a held merge as due in `src/ui.rs` or `ui/app/25-first-steps.js`, check what releasing it does: keep `main_failing` current while held, and not due while it is set; never promise an automatic merge when `merge_owner` is set. Test each with a hold. (evidence: #4651 review-1 4e62a8e2d2da, #4651 review-2 8eb187f1e34e)
- When measuring textareas in `ui/app/50-health.js`, keep rows while hidden (`clientHeight` is 0) but reset when emptied. In `tests/md_preview.test.cjs`, test editing another field during Preview, without `field-sizing`. (evidence: #4647 review-1 79de66024ef5)
- When a failed `ui/app/` Save focuses a fallback control, such as the filter in `ui/app/52-sharing.js`, link it to the error with `aria-describedby` until cleared. Test with all choices filtered out. (evidence: #4647 review-1 79de66024ef5)
- In `src/ui/capacity.rs`, bind Apply to the confirmed agent set: send it with the proposal ID; refuse or limit to it if peers changed. Test a reconnect while the dialog is open. (evidence: #4653 review-1 4e4a3b522e0c)
- In `src/agent/peer_control.rs`, distinguish unsent from unanswered changes; never report a peer that dropped after the send as not asked. Test a disconnect before the reply. (evidence: #4653 review-2 0edbfa451326)
- Use custom `ui/pane-filter.js` counts for polite announcements and change detection, also under All. Test a live change to only the custom count in `tests/peers_toolbar.test.cjs`. (evidence: #4653 review-3 274ad238d4d7)
- In `src/agent/pull_requests.rs` and `pull_rounds.rs`, push a commit kept after a failed push before another fix on that head, whatever CI or comments say; keep its wait and Retry until pushed, the head moves or the base is retargeted. Test CI passing before Retry. (evidence: #4666 review-1 93bbb4f42790, #4666 review-2 2abfcf7a846f)
- In `src/agent/pull_rounds.rs`, tell content push refusals (secret scanning, file size, workflow scope) from token or network failures; rerun the model instead of resending. Clear used `address_requested` grants to avoid loops. (evidence: #4666 review-1 93bbb4f42790)
- In `src/agent/`, never delete a worktree or reset a round until edits are saved or handed over, even on failed exports, patches over `MAX_PATCH_BYTES`, unreadable worktrees, unknown file counts or upgrades. Until then wait uncounted on its peer. (evidence: #4652 review-1 1975ec444706, #4652 review-2 8b39687edf0d, #4652 review-3 24c54f9eea35)
- In `src/agent/tasks.rs`, classify uncounted errors, like an expired sign-in, before ordinary retries but keep provider fallback; skip same-provider retries. Uncount only if every route failed on it alone. Test one, several and mixed routes. (evidence: #4652 review-1 1975ec444706, #4652 review-2 8b39687edf0d, #4652 review-3 24c54f9eea35)
- Gate a round on the minimum release only when it has an owner's pending request and a patch, and isn't `unmatched`. Enforce it on every placement path, including the fallback in `src/plan/running.rs`, not only `QueuedRound::unfit`. Test the chosen member disconnecting before dispatch. (evidence: #4652 review-1 1975ec444706)
- In concurrency tests like `tests/gh_token.rs`, hold all workers at a per-round `Barrier` until every one is ready, then make the contended call; otherwise early threads finish before later ones spawn and the test never exercises the contention it claims. (evidence: #4782 review-1 cc64cf283491)
- In `src/ui/tools.rs`, decide Work IQ wording and rules from the built server's `workiq`, not the request's `body.workiq`: plugins and pasted MCP configuration can offer Work IQ with that flag false. Test an imported Work IQ offer's activity message. (evidence: #4792 review-1 184c5a86669d)
- In `ui/tools.js`, take MCP offer eligibility and warnings per folder and access level from `/api/mcp`, computed by `McpServer::allows`; never compare access levels by option order in the page. If the API lacks a field, add it there. (evidence: #4792 review-1 184c5a86669d)
- When documenting MCP access defaults in `docs/security-model.md`, check each way to offer a server: the web form defaults to the folder's maximum, not `full`, and Work IQ's exception covers only its dedicated option, not imports or plugins. (evidence: #4792 review-1 184c5a86669d)
- In `src/tracker/closed_work.rs`, hold the resume lock of the creating run and of every run sharing its step issues from the last in-use check through remote writes and save; `settling.lock` alone doesn't stop resumes. Test resuming each kind of run during cleanup. (evidence: #4791 review-1 5c4a8cd483b6, #4791 review-2 96443371746d)
- In `src/tracker`, a capped comment search is incomplete: return a retryable error, not absence. After a lost close or update reply, persist the pre-write state and revision and skip the retry if a person reopened the item. Never record a text-matched issue as created by the run. (evidence: #4791 review-1 5c4a8cd483b6)
- When adding or renaming a `docs/` heading or a link to one, check that the `#anchor` matches a heading on the target page; run `cargo test --locked --test new_repo the_get_started_guide_covers_both_hosts_and_links_the_azure_devops_page`. (evidence: #4791 ci-1 601fae7b3cc3)
- In `src/runs.rs`, make a new kind of step failure veto every success path: `passed()`, `checked_pull_request()`, `team_verdict()` and nested `evidence.team` records. Test it on an unrelated step beside proven claims, a merged PR and a team. (evidence: #4798 review-1 44a608a756d9, #4798 review-2 a177d2bbd6ed, #4798 review-3 7fdb4c1278c8)
