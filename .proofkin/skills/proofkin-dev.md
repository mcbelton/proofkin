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

- When you change how src/pulls.rs or src/agent/pull_requests.rs counts a pull request step's review and CI-fix rounds, or how it words the 'waiting for a person' status, search tests/pull_reviews.rs for tests that wait for that exact status text and run them by name. Those tests time out instead of failing fast when the text changes. (evidence: #1719 check-1 29d8642942b0)
- In src/tracker, when a read of existing GitHub issues fails (the result is None or unknown), do not create issues as a fallback on any path, including the start and continuation paths. Treat an unreadable state as 'make nothing now', as the function's own doc says, or an issue GitHub already created is made twice. (evidence: #1801 review-1 f18c35e2f28c)
- When you add a field to a saved profile store that a background task writes, such as an agent's OS written by remember_os through spawn_blocking into the trust store, look for tests in tests/agents.rs that compare the whole store with assert_eq. Change them to compare only the fields they test, so the background write of the new field can't make them fail now and then. (evidence: #1812 review-1 e91691c3f7f5)
- When you change a web UI screen's CSS or script, such as the Conversations screen in ui/app.css or ui/app/, make sure it still passes the 'ux' CI check. That check opens each screen at several widths in both light and dark themes and fails on any UX problem it finds, including at a width as common as 1024 px. (evidence: #1837 ci-1 27d436d4263c)
- Any new API request a screen sends when it opens must succeed against the seeded e2e agent, or handle a missing feature quietly. A failed request shows an error toast, and that toast makes the 'ux' check fail on many screens, for example on the axe color-contrast rule in the dark theme. Fix the failing request, never the toast's colors. (evidence: #1837 review-1 608e0020d21d)
- When you rename something users see in the web UI, such as a tab, search the whole crate for the old name, not only the screen's files. Also update CLI hints in src/start.rs and src/main/ that send people to it, and lines built from shared constants, such as the feed, audit and 'cancelled by' text that names it. (evidence: #1876 review-1 fe221eeb4e16)
- When a renamed label is also saved as data, such as a task's via value "Develop", keep the saved value as it is so existing records still match. Change only the text that is shown, where it is shown. (evidence: #1876 review-1 fe221eeb4e16)
- When you change how Proofkin calls the az CLI for Azure Repos, such as which commands or arguments it uses to queue or read build validations, also update the fake az in tests/fixtures/azure_repos_az.cjs so it answers the new calls. Then run the tests in tests/azure_repos.rs by name. If the fake doesn't answer a call, or two agents calling it at once lose each other's changes, those tests fail; keep its state.lock around every call. (evidence: #1895 ci-1 4a99f0995c5a)
- When you change the machine groups screen's hours charts, cost checks, capacity proposal or upgrade notes, run `node tests/machine-charts.test.cjs` and `node tests/capacity-proposal.test.cjs` directly, and update those node tests to match the new behavior. The Rust tests ui::machine_groups_show_the_hours_charts_check_costs_and_upgrade_notes and ui::the_machine_card_shows_the_bosss_capacity_proposal_with_its_evidence run them, so CI fails when they are stale. (evidence: #1907 ci-1 e1b9a5acf690)
- When a rule must stop a plan or merge from changing protected paths such as .proofkin/** (for example the never-merge checks in src/ui/develop/never.rs), check the files the pull request or step actually changes. Do not search the plan's text, the review's words or the resume's steps for the literal path: other wording gets past such a check. (evidence: #1913 review-1 2bfd2e417e07)
- When you order a peer's shared task queue in src/agent/ (for example order_queue in src/agent/slots.rs) by a priority that requesters set, remember that one peer can serve several bosses, including other people's. Apply a requester's priority only among that requester's own tasks: another person's boss's tasks wait as normal among the others, in the order they came, unless the owner lets every boss's priority count (proofkin agent limits --honor-priority all). (evidence: #1912 review-1 c28f36702b3b)
- Treat names or text a peer reports about itself, such as hello or DisplayName values, as untrusted before putting them in a pull request, issue or comment opened with the owner's GitHub account. Neutralize @someone, links and markdown, for example by showing them as inline code. (evidence: #1990 review-1 2bdcf4500857)
- When you change how src/plan/running.rs reroutes a waiting step, e.g. to #any after a grace period, keep a step pinned to a name not on the allowlist failing with 'not connected', since the plan check treats it as an error. Run agents::plan_steps_after_a_failure_are_skipped by name. (evidence: #2023 review-2 1b226d775329)
- When you stop a step's timeout clock in src/plan/step_clock.rs during a state such as merging, add a separate limit for that state. The conflict-resolve loop has no attempt limit, and Claude and Codex runs have no time limit of their own, so the step could otherwise run forever. (evidence: #2023 review-1 9e6d9e8fc2c9)
- When src/presence.rs learns a peer's usual absences, count only the time this agent was running as watched. An outage still going on at a restart, such as every --upgrade, is lost, so counting that time as present hides real absences. (evidence: #2023 review-1 9e6d9e8fc2c9)
- When a web UI button has an aria-label, make it include all the text the button shows, such as badges and counts like 'N chars', or drop the aria-label. Otherwise the 'ux' check's axe rule label-content-name-mismatch fails (serious) on every screen that draws the button. (evidence: #2083 review-1 b9776810c182)
- When you add seed data to the e2e test agent in e2e/agent/start.mjs, such as a knowledge topic, check the UI parts that data makes the page draw for the first time, like the Knowledge list in ui/app/50-health.js. (evidence: #2083 review-1 b9776810c182)
- In ui/app, do not put a short time limit on every request in api(). Limit only requests a button waits on, as limitedFetch's doc says. Page loads like /api/state and /api/ops can take over 15 s on a busy agent, and a timeout there wrongly blames the browser or other tabs. (evidence: #2090 review-1 8469fa5b5f27)
- When you change what a step's timeout covers in src/plan/step_clock.rs, update absences::expected_ms in src/plan/absences.rs to match. Cap only the time the timeout limits. Otherwise placement underestimates how long a step runs and can start it on a member whose usual absence begins before it ends. (evidence: #2088 review-1 e4c1cb9af67d)
- When the stand-in saves a new file on the owner's machine, such as under standin/, add it to the 'Kept, on the owner's machine only' table in docs/stand-in.md's Data handling and retention section. Say what it keeps and for how long, and fix the 'Not kept' text if it is no longer true. (evidence: #2174 review-2 f800b62d2ff7)
- Cap background runs that call the model, such as stand-in eval reruns in src/standin/going_live.rs, by case count and frequency. Proofkin's own writes, like saving a graded answer to a topic's knowledge, still change the topic and must still run its cases, but only once the topic has stopped changing, not at every look. (evidence: #2174 review-1 13e7c9abed97)
- When an owner's OK in src/repo_connect.rs commits or applies something they were shown, such as the CI pipeline YAML, send what was shown (or its hash) with the confirm. Commit exactly that, and refuse if the derived content or the file already on the branch has changed since. (evidence: #2173 review-1 030b5e332de2)
- Keep model-call cost in chat memory upkeep bounded as a conversation grows. A periodic rebuild in src/chats/memory/update.rs must not reread every turn from the first one each time, since total prompts and judge calls then grow with the square of the conversation's length. (evidence: #2198 review-1 a47a445426e2)
- When a background stand-in job, such as learning, reads chats or channels through Work IQ, keep part of the shared Purpose::StandIn daily budget for the live stand-in and stop the job before it uses that part. (evidence: #2186 review-1 005ded2129d4)
- When a repository folder can have its own GitHub account (e.g. saved in repo-accounts.json), use that account in every later operation on the folder, not just the clone. (evidence: #2206 review-1 6d72f34c6b47)
- When a quota in src/agent/ lets later tasks from another person's boss go uncounted, such as later rounds of a pull request step, check them against what this peer recorded, like the branch or pull request the first task opened. Don't rely on run or step labels the requester sends. (evidence: #2231 review-1 85cbf2a80266)
- When placement in src/plan/ starts skipping squad members because of a limit they report, such as an hourly quota, find the tests (tests/ui.rs, tests/agents.rs) that make a member refuse through that limit. Keep what they test by making the member refuse in a way placement can't foresee, such as a usage cap, and test the new skip on its own. (evidence: #2231 review-2 10df7a92980a)
- In src/tracker/guard.rs, fail closed when a step's repositories can't be determined, e.g. when work_repositories is empty because the members holding its folder are offline. At plan check, start and resume, an empty list must block or defer tracker writes, not count as passing. (evidence: #2233 review-1 1fb2f4d6a3e4)
- Send every tracker write about a run through the tracker guard's rules for that run's repository, including UI actions like filing performance fixes in src/ui/checks.rs. Search for tracker::open_for callers; the profile's default tracker may be public while the run's repository is private. (evidence: #2233 review-2 4f76614b586e)
- When src/agent/connections.rs limits a step's connection drops or time away, reset that count once the member is back, still holds the step and stays connected for a while. Otherwise a long step fails on brief sleeps hours apart, moves to another member and is run twice. (evidence: #2301 review-1 ce6641e49f2d)
- When code moves a profile's folders, such as its work dir or clones in src/work_dir.rs, also update the share paths of the profile's digital workers. Their shares copy the owner's paths (src/workers.rs), so updating only the owner's shares leaves workers pointing at deleted folders. (evidence: #2399 review-1 7084370be751)
- Don't read a Windows registry value from reg.exe output and write it back with reg add, such as the account's PATH. reg.exe prints in the console's code page, and a lossy UTF-8 decode breaks every non-ASCII entry. Read and write such values through an API that keeps Unicode intact. (evidence: #2399 review-1 7084370be751)
- Code that finds the Windows host's Proofkin home from WSL, such as through cmd.exe interop in src/machine_link.rs, must honor this process's PROOFKIN_HOME. Otherwise tests that run with a temporary home write files into the developer's real Windows home. (evidence: #2399 review-1 7084370be751)
- When you measure run time segments that are compared with limits the runtime counts in awake time (e.g. src/run_ledger.rs totals used by src/run_bottlenecks.rs), use crate::awake time, not SystemTime wall time. Otherwise a sleep of the boss's machine is booked as wait or model time. (evidence: #2407 review-1 0df675388bb9)
- When a claim in evidence/claims/ or a docs/ page says which item the code picks, such as the member a step ended on, make the code pick exactly that item. Add a test case where the possible picks differ, or reword the claim and docs to match the code. (evidence: #2407 review-1 0df675388bb9)
- When you change how src/plan/waits.rs decides which paths in a step's text count as overlap (change sentences, the lists under them, context or cause mentions), run cargo test --locked --lib plan::waits before you finish. (evidence: #2440 check-1 47bcbc7d34ae)
- When a develop session takes a hold, such as a lead's merge hold in src/ui/develop/holds.rs, release it on every way the session or turn ends: end, cancel, timeout, delete, and automatic archiving in routes.rs. Make held() in src/develop.rs count holds so a session that holds one isn't archived. (evidence: #2436 review-1 17cbe1ca6e31)
- When a develop session starts a detached tokio::spawn task, such as a plan draft in src/ui/develop/drafts.rs, keep an abort handle per session and abort it when the session is deleted. Otherwise the task keeps using the model and its work guard, delays restarts, and drops its result. (evidence: #2436 review-1 17cbe1ca6e31)
- Before an event becomes the only way content reaches a model, check its size limit. For example, Event::new cuts text at MAX_DRAFTED_CHARS. Put the content first, or give a tool that reads it back whole, so long text such as a plan isn't silently cut. (evidence: #2436 review-1 17cbe1ca6e31)
- When src/llm/policy.rs or commandRefusal in bridge/index.mjs refuses shell commands that reach Proofkin's home profiles, check the whole command, not one word at a time. A cd to home then a relative path, %HOMEPATH%, GetFolderPath, ~ or wildcards get past word checks. Change both copies alike. (evidence: #2441 review-1 96342d01d49b)
- When src/agent/tasks.rs refuses a step's changes to protected files such as .proofkin/*.md, don't fail the task while attempts remain. Name the refused files and let the model retry, as the conflict-markers check does. A repository-wide replace can touch those files by accident. (evidence: #2441 review-1 96342d01d49b)
- When refusing commands that name .proofkin, still allow reads of the repository's own committed files through a Git revision, such as git show HEAD:.proofkin/x.md, origin/main: or the index form :path. Review steps use these to compare with the base. (evidence: #2441 review-1 96342d01d49b)
- In src/plan/fan_in.rs, before skipping a step's patch because the plan says its work is already in another step, check that it was built on the shared earlier step's current version. After a sign-off asks for changes, only some steps run again, and finished parallel steps keep old work. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When merging step patches in src/worktree.rs with git apply --3way, handle deletions, renames and paths missing from the index. Pass these conflicts to the model; don't fail the task through a ? in src/agent/tasks.rs. Git can't three-way merge a deletion, so a rerun fails the same way. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When a step field such as apply= can hold a list, update every UI editor for it, including the Start from select in ui/plan-builder.js and setApply in ui/plan-designer.js. Show and edit the whole list, or make the field read-only, so editing it doesn't drop the other values. (evidence: #2461 review-1 6fa5f0ebe3ab)
- When you add or change a built-in inbox action handler (src/inbox/actions/builtin.rs), update the tests in src/inbox/actions/tests/assigned_work.rs that compare the list of built-in handlers or triage kinds exactly. Run them by name, because they fail with left == right when the list changes. (evidence: #2453 ci-1 1958a16c8d83)
- Redact every piece of model output that an inbox action posts or saves, including nested fields such as a proposal's inline thread texts in `at`, not only text, title and target. Struct-update copies (..proposal) pass unredacted fields straight to posts and runs.json. (evidence: #2453 review-1 d32f0b5c6296)
- Count a model call before you make it, and count failed or unparseable runs toward daily caps such as max_reviews_per_day. Don't forget them or count them only on success, or a failing input causes repeated uncapped calls on every look. (evidence: #2453 review-1 d32f0b5c6296)
- In src/inbox/actions, treat text a model wrote after reading an untrusted issue or message, such as a proposal's goal, as untrusted too. Pass it to the planner or drafter as data, like ItemText, and never in the section the drafter reads as the owner's own instructions. (evidence: #2450 review-1 be7cf65b7cd8)
- In an inbox handler's loop (src/inbox/actions/engine.rs), when one request's GitHub read fails, such as a 404 or 410 on the issue, record a failed run and continue. Don't let the error stop the loop: the request is retried first every time, so the handler's other requests never run. (evidence: #2450 review-1 be7cf65b7cd8)
- When an issue lives in a separate tracker repository, look up policy such as plan in the repository where the work happens, not in the tracker. If several repositories share the tracker, use the one triage named if it is one of them; otherwise leave the issue out as ambiguous. (evidence: #2450 review-1 be7cf65b7cd8)
- When a saved run record gains a field and older records need a fallback, save an empty value as distinct from a missing one, for example Some(empty) rather than None. Otherwise a new record with nothing in it falls back to the old-record path, and a released hold comes back on the next resume. (evidence: #2485 review-1 ac813387b61d)
- Don't find a run's merge holds or step holds by the audit record's run field. Holds and releases from a step card, a lead, proofkin pr or the API are audited with no run; only merge=hold writes one. Use the record's step and pull request, or save the holds with the run. (evidence: #2485 review-1 ac813387b61d)
- When state must carry over when a run resumes, test the whole path: create it through the API or UI, end the run, resume, and check the result. Also test release then resume, and a chain of resumes. Tests that set the saved fields by hand still pass if the save is removed. (evidence: #2485 review-1 ac813387b61d)
- When consuming Codex SDK events in bridge/index.mjs, fail a turn only on turn.failed, as thread.run() and spawnCodexQuestion do. Codex also sends 'error' events for stream errors it retries itself (e.g. 'Reconnecting... 1/5'), and the turn keeps running, so throwing on them fails healthy runs. (evidence: #2537 review-1 f9d18e7c0fa3)
- In src/llm/timing.rs, close an attempt's open Copilot tool calls when that attempt's run returns, not at the task's finish(). End events go missing after a timeout's abort, a session error or a lagged subscription, so an open call would otherwise count checks and commit time too. (evidence: #2537 review-1 f9d18e7c0fa3)
- When timing records hold retries or rate-limit waits until a later successful model call, make finish() keep the pending retries, waits and any open rate-limit start, even with no turns, as the bridge's closeTurn() does. Otherwise runs that fail on 429s lose their provider time. (evidence: #2537 review-1 f9d18e7c0fa3)
- When you change scripts in ui/app/, update and run the node tests that load the whole app, such as tests/develop.test.cjs, early_events.test.cjs, stream_delay.test.cjs and ui_reconnect.test.cjs. The ui:: Rust tests that run these files fail on Linux and Windows CI when the tests are out of date. (evidence: #2538 ci-1 50262277e23e)
- Before you write a struct literal such as plan::controls::Pause in new code, check the struct's current fields and set every one, including recent ones like `from`. Otherwise the build fails with E0063 in both the clippy and changed checks. (evidence: #2538 check-1 8d37e3f9ba73, #2538 check-2 8d37e3f9ba73)
- To tell whether a pull request has a review asking for changes, don't rely only on GitHub's reviewDecision. It is null unless branch protection requires reviews, so also read the latest review state of each reviewer. (evidence: #2538 review-1 6776d6971993)
- When you add a field to a struct such as plan::StepState, search src/ and tests/*.rs for every struct literal that builds it, such as in src/resume.rs and tests/pull_reviews.rs, and update each one. Then run cargo clippy --all-targets so test targets are compiled too. (evidence: #2544 check-1 60e628de26be)
- When a guard keeps work-repository content off personal or unknown machines, enforce it on every path that sends it: mark outputs from work folders and carry that mark forward, like sent_labels, so sign-offs and later steps are checked; also filter PR reviewers and approvers. (evidence: #2452 review-1 7d9d072d32be)
- Clone a repository only through paths that run check_clone, including repo connect's reading copy; link_url_unchecked skips it. Otherwise a work repository is cloned on a personal or unknown machine that repo link would refuse. (evidence: #2452 review-1 7d9d072d32be)
- Make work and managed checks fail closed: treat a repository connected with a token as possibly work, as unreadable accounts are. Don't count a machine as managed only because it reports MdmUrl or WorkplaceMdmUrl; a personal PC registered with Entra can show them. (evidence: #2452 review-1 7d9d072d32be)
- When code reads replies from an outside MCP server, such as @microsoft/devbox-mcp in src/devbox_wake.rs, check the pinned package's real reply fields first. For example, a start returns an OperationStatus whose ID is in name, not operationId. Make the fake fixtures reply the same way. (evidence: #2541 review-1 1d04416e754f)
- When you add a side effect, such as waking a Dev Box, to shared placement code like pick_peer in src/plan/routing.rs, find every caller of squad_choice_with. Make the effect opt-in, so read-only checks in src/ui/images.rs, src/ui/plan_images.rs and src/ui/tasks.rs never start a machine. (evidence: #2541 review-1 1d04416e754f)
- If you change how ui/ wires up the image-view dialog or its guardDialog call, update tests/message_images.test.cjs and run ui::message_boxes_attach_images_and_show_the_images_sent_full_size by name. That node test matches the source text with a regex, so a reworded but correct change fails it. (evidence: #2542 ci-1 7c743954755c)
- In src/plan/waits.rs, keep skipping paths named only as a comparison, such as 'as X already does', when counting the files a step changes. Allow words like 'already' or 'also' between the path and the verb, and plural 'do'. Checking only the word right after the path counts these paths again. (evidence: #2542 review-1 70dae533a894)
- In src/fix_main.rs and src/fix_main/revert.rs, don't send a one-time GitHub read error after the plan is drafted, such as a 502 on a comment read, to failed() with its 30-minute RETRY_MS block. Retry it, or wait the normal TICK and keep the draft. (evidence: #2542 review-1 70dae533a894)
- When Proofkin stops a gh extension command such as gh webhook forward (src/inbox/actions/follows/listen.rs), kill the whole process tree with a process group or Windows job object. kill_on_drop kills only gh, so the gh-webhook child keeps running and holds the repository's only forward. (evidence: #2539 review-1 3161de3ddf26)
- When escaping untrusted text inside the external_content envelope (src/boundary.rs), also escape closing tags with no final '>', such as '</external_content' at a line's end. Test those partial forms too, not only the complete tag. (evidence: #2539 review-1 3161de3ddf26)
- In src/plan_draft.rs, add any text to a drafted plan before the check-and-retry loop, or check the plan again afterward. Match lines the way the plan parser does, with trimmed lines and length limits, so a draft that passed can't fail because of text added later. (evidence: #2539 review-1 3161de3ddf26)
- Don't add or edit a CHANGELOG.md: this repository keeps none. Describe user-visible changes on the matching docs/ page (README.md only gets a new area's entry); release notes come from merged pull requests. (evidence: #2546 review-1 fa68ed858fb2)
- When src/tracker gives tasks GitHub issue comments, also query isMinimized and minimizedReason and leave out comments a maintainer hid, such as spam, abuse or outdated ones. Otherwise hidden or outdated text still reaches every step that works on or names the issue. (evidence: #2546 review-1 fa68ed858fb2)
- When a Worktree reports warnings such as cache_warnings(), read them in every caller, including the Worktree::for_pull_request rounds (CI-fix, conflict and review in src/agent/pull_rounds.rs, pull_requests.rs and src/pulls/ci.rs), not only plan tasks in src/agent/tasks.rs. (evidence: #2546 review-1 fa68ed858fb2)
- When you change the gh calls Proofkin makes for pull request steps or batch merges, update the fake gh in tests/fixtures/pull_review_gh.cjs so it answers each new call. Then run the affected tests in tests/pull_reviews.rs by name: if the fake doesn't answer a call, they time out instead of failing. (evidence: #2579 ci-1 b58a8fb5a9f6)
- When you add a nested element such as another <summary> inside a UI box in ui/app/ (for example .skills-box in ui/app/30-squads.js), search e2e/ux/pages.mjs and e2e/tests/ for locators on that box and tag, and make them match one element. (evidence: #2581 ci-1 d99f310796d7)
- When an e2e UX fixture adds data such as a squad only to the /api/state response, also seed it in e2e/agent/start.mjs. The live peers SSE event replaces state.squads, so data added only to /api/state disappears and the screen's locators fail or time out. (evidence: #2604 review-1 64c39efefda5)
- When you change e2e/ux/rules.mjs or a UX rule's message, update the expectations that match that text in e2e/tests/self-test.spec.mjs and e2e/tests/dialog-contract.spec.mjs. Otherwise the 'ux' check fails on expect(...).toMatch. (evidence: #2604 ci-1 1f1a1cfa0106)
- When you change dialog names, focus or announcements in ui/ scripts such as ui/idea.js or ui/plan-family.js, update and run node tests/standin_setup.test.cjs. The Rust test ui::the_standin_setup_dialog_works_with_the_keyboard_and_a_screen_reader runs it and fails on Linux and Windows CI. (evidence: #2604 ci-2 a05f2d289bf5)
- When you add or change a plan header option or step kind the parser accepts, or its description, update ui/plan-text.js and keep each header's description to one short line. Run cargo test --locked --lib plan::parsing::the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes by name. (evidence: #2616 ci-1 6abf5d924db9)
- When a pull request closes an issue, meet every acceptance criterion in that issue, even if a review asks for less. For example, a check added to the plan drafter must also run in the normal plan check in src/plan/conventions.rs, with tests for each exception the issue names. (evidence: #2616 review-1 23f7c80f64c6)
- In src/inbox/actions and src/ui/inbox.rs, when a read of handlers, allowlist, squads or the handler catalog fails, never treat it as empty. Keep the data that loaded, and show a redacted error for the affected section. (evidence: #2696 review-1 aec288e16fc5)
- When the UI offers fallback choices because a read failed, such as the built-in verdicts act/fyi/none when the handler catalog can't be read, the POST that accepts them must not require that read. (evidence: #2696 review-2 1b89f789b0d9)
- For inbox sign-offs, an HTTP success can still record a proposal in a failed terminal state. Base Retry on the recorded state and digest, and test it on the failed Approve path. Never retry a completed, partial, uncertain or changed action; say why and give a safe next step. (evidence: #2696 review-1 aec288e16fc5)
- When a file lock in a fake tool such as e2e/agent/gh.cjs records its owner, write the record to a temp file first. Then link or rename it into place atomically, so the lock never exists without an owner. Before unlinking a stale lock or your own lock, check it is still the same owner's. (evidence: #2707 review-1 356f8d4b41a6)
- Publish every lock-like file atomically with its owner, including helpers such as stale-lock breakers, not only the main lock. Add deterministic tests that delay a publisher between steps to prove two waiters can't both proceed or remove a replacement lock. (evidence: #2707 review-2 fcb622f8a918)
- When an inbox source such as src/inbox/sources/azure.rs detects new assignments between polls, read each changed item's revision history; comparing only the assignee at since and now misses owner -> other -> owner. Test that case and an ordinary edit while assigned to the owner. (evidence: #2703 review-1 e73e5f57cdea)
- In src/inbox/actions/rule_of_two.rs, count a Plan action as able to change external state unless its plan is enforced to be internal-only. A plan can still write to the tracker or include a ship/PR step, so exempting the Plan handler kind lets it act without approval. (evidence: #2703 review-2 dd92e8e684db)
- When Proofkin runs tools a repository controls, such as hooks in src/hooks_check.rs, run them only on a runner that blocks network access and writes outside its scratch workspace. If the worker can't enforce that, report it and don't start the tool. Detection-only work can still run. (evidence: #2705 review-1 fd85f0696796)
- When you put changed file paths into a tool's argv, such as pre-commit in src/hooks_check.rs, reject or rewrite paths that look like options (for example, starting with '-') so a filename can't pick the config. Test it with a harmless option-like filename. (evidence: #2705 review-2 0c31e556a1e7)
- When a security scanner or review finds a gap, fix the runtime code. Don't weaken the safety promise in docs or evidence claims to match the code. (evidence: #2705 review-2 0c31e556a1e7)
- When src/fix_main gathers CI artifacts as evidence, such as the ux-report, upload a small failure summary as its own artifact and prefer it. Full screenshot and trace archives can reach about 300 MB and exceed the 100 MiB download cap. Keep downloads bounded, and test a full report over the cap. (evidence: #2708 review-1 bd533a0eaf85)
- When a UI action POSTs to start work, such as Develop Send creating a session and then a turn, send a stable idempotency key for the same pending attempt on each POST, and a new key when the user changes the input. Then a retry after a lost reply can't start a second turn or session. (evidence: #2737 review-1 362786a3703e)
- When a confirmDialog becomes Cancel-first, search tests/*.cjs for focus checks on #confirm-ok, such as in tests/factory-accessibility.cjs and tests/inbox_back.test.cjs. Change them to #confirm-cancel and run their ui:: Rust tests by name, or Linux and Windows CI fail. (evidence: #2737 review-3 cf34a2a57432, #2737 ci-2 f93fd1221391)
- When you make untrusted markdown in ui/markdown.js show a link's destination host, apply it to every path that creates a link. This includes issue and PR refs that mdRefs generates from chatRefs, not only mdLink. Test both issue and PR refs in untrusted text, and leave trusted rendering unchanged. (evidence: #2738 review-1 cf46291ca185)
- When you change what ui/markdown.js renders, search tests/*.test.cjs for every node test that checks rendered text, such as tests/inbox_back.test.cjs and its /^Back: / match, and update it. Run the ui:: Rust test that runs it by name, or the test check fails. (evidence: #2738 ci-1 19581bbaee29)
- In src/plan_draft/decisions.rs, don't flag a `// decision:` line that the owner's redraft note changed as a dropped error, or give a working way to accept the change. planDraftProblems in ui/app/45-playbooks.js blocks Run plan on any such error until the old line returns. (evidence: #2789 review-1 b4fdc432aa50)
- In src/outbound.rs, apply each Markdown link and image rule to the matching raw HTML too. Add ' (host)' after an <a href> whose text isn't its address. Treat <image> as <img>, since parsers turn it into one. Test both inline and HTML-block forms. (evidence: #2791 review-1 81fad43f40b5)
- Filter outbound text the way each host renders it, not only as CommonMark parses it. Strip blockquote '>' markers before you read HTML tags from a source range. Treat Azure Repos' `![alt](url =WxH)` as an image, even when its alt text is empty. (evidence: #2791 review-1 81fad43f40b5)
- The external_content envelope escape has two copies: CLOSING in bridge/index.mjs and CLOSING_TAG in src/boundary.rs. Keep them matching the same forms, including a closing tag with no final '>'. When you change one, change the other. (evidence: #2791 review-1 81fad43f40b5)
- When you change `ui/standin.js`, update `tests/standin.test.cjs` to match. Run the Rust wrappers in `tests/ui.rs` by name for each affected section: `answer` alone misses `messages`, `reading` and `compose`. The Node script needs a section, base URL and token. (evidence: #2794 ci-1 b7fdf618bcb2)
- In stand-in UI handlers that await a request, such as Done or Send in ui/standin.js, apply selection and focus changes only if the acted-on entry is still selected when the response arrives. Otherwise keep the message the user moved to and its focus. (evidence: #2794 review-1 3540996ab28c)
- When the UI merges a returned stand-in entry into its cached copy, clear omitted optional `Entry` fields such as `mark`. Preserve queue-only fields such as `no_draft` when absent, as `standinLogReplace` in `ui/standin.js` does. (evidence: #2794 review-1 3540996ab28c)
- In `src/workiq/stdio.rs`, use one deadline for setup, handshake replay, stdin write and response. A stdin write timeout closes the connection and kills the CLI. A response timeout drops only that call's waiter; `stop_if_hung` stops the CLI only if nobody else is waiting. Make queued writes cancellation-aware without leaving partial lines, and await the child's exit after a kill so Unix leaves no zombie. (evidence: #2793 review-1 01c95ca9e12d)
- When you sanitize a list a newer peer sends, such as tool-progress sources in src/tool_progress.rs, clear the whole list if any value is unknown (deserialized as Other). Keeping only the known values makes a mixed summary wrongly specific instead of falling back to the generic text. (evidence: #2793 review-1 01c95ca9e12d)
- When you change peer tool-progress summaries (src/tool_progress.rs, ui/app/20-chats.js), update tests/chat_workiq.test.cjs and tests/ui.rs, then run ui::a_peers_tool_summary_shows_live_in_the_asking_chat_and_goes_with_its_turn by name. Its assert_eq failed in the Linux and Windows test checks. (evidence: #2793 ci-1 9a1947745f48)
- When a docs/ page such as docs/trust.md summarizes a rule that comes from several issues or pull requests, link every source the issue names next to that heading, such as both #2668 and #2709, so each part can be traced from the summary page. (evidence: #2800 review-1 45f77986a7ba)
- In src/github_events.rs, match a delivery that names pull request numbers only by those numbers. Use head or branch fallback only for unnumbered deliveries, such as CI events. Otherwise PRs that share a head but target different bases all wake for one PR's review. (evidence: #2801 review-1 c29d02ab2569)
- When replacing a gh webhook forward, keep a stopping state and start the new forward only after the old process tree has exited. Dropping the task only requests an abort, so the new forward collides with the old hook ('Hook already exists') and backs off. (evidence: #2801 review-1 c29d02ab2569)
- When a polling worker switches to GitHub event wakes with a longer interval, keep the first read at the old short pulls.poll() interval. Add a wake, with cache invalidation, for each input it waits on, such as merge rules. A late subscriber gets no connect wake. (evidence: #2801 review-1 c29d02ab2569)
- When a `windows.yml` job that a merge waits on runs for pull requests, give it the same condition for pushes to `proofkin/queue/**`, so the queue can't merge before its check is registered. Keep the `windows` call in `ci.yml` PR-only, or both run and cancel each other. (evidence: #2811 review-1 860430128066)
- When choosing a peer to run an LlmTask, such as a lessons repair worker, admit only peers whose capabilities include that task's provider. A non-empty list is not enough: send_task_with in src/agent/delegation.rs refuses the peer, and preferring the saved worker keeps picking it. (evidence: #2837 review-1 d9654542a84a, #2837 review-2 983825392db7)
- For delegated tasks that must survive a restart, reserve and save the task ID before sending. When recovering, resend the original request unchanged (same head and inputs). begin_serving replays a cached result only if the whole task matches, so a changed request runs the round again. (evidence: #2837 review-1 d9654542a84a)
- When code in `src/agent/workspace.rs` or `tests/agents.rs` tells processes apart across snapshots or checks that one exited, compare PID, start time and, on Windows, the parent (`identity()`). Windows reuses a freed PID at once, so PID and start time alone can match a different process. (evidence: #2837 ci-1 61e148cd4f79)
- When a tracker list mixes items from several repositories, as in ui/app/60-workiq.js, ui/plan-tree.js or src/tracker/suggest.rs, order equal-ranked items by creation time before issue number. Numbers show age only within one repository. Carry the timestamps into nested sub-issue rows too. (evidence: #2836 review-1 59a9f9ebbc5c)
- When UI code in ui/app/ parses or prefills a value the server also checks, such as a squad, peer or squad:folder place target, use the server's exact pattern and length limits. A stricter client pattern silently drops values the server accepts. (evidence: #2836 review-1 59a9f9ebbc5c)
- Pass irreversible: true to a confirmDialog whose action notifies others or acts on GitHub, such as closing an issue, even if it can be reopened. The ux check's dialog-contract rule 8 needs these dialogs to open on Cancel. (evidence: #2836 review-2 232705742d78)
