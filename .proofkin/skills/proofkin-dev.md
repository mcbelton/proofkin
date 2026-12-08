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
- Document what users see in `README.md`, and on the page of `docs/` it belongs to.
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
