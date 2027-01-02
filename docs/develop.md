# Develop Proofkin

How to build, test and release Proofkin from its source. The
[Quick start](../README.md#quick-start-windows-after-setup) is on the front page.

## Requirements

| Tool | Version | Needed for |
| --- | --- | --- |
| Rust toolchain (`rustc`, `cargo`) via rustup | **1.94+** (Copilot SDK minimum); tested on 1.100 | Build, run, test |
| `clippy`, `rustfmt` rustup components | matches toolchain | Lint and format |
| Linker toolchain: MinGW-w64 **or** MSVC Build Tools (Windows only) | any recent | Linking; the GNU target also needs `dlltool` |
| Node.js + npm | 18+; tested on 24 | `claude` and `codex` providers (bridge), bridge tests |
| GitHub Copilot CLI + a Copilot plan | recent: one that speaks protocol v4 (`proofkin doctor` checks) | `copilot` provider (each agent runs its own instance) |
| GitHub CLI (`gh`) | 2.40+ | Recommended: easiest way to give agents different GitHub accounts |
| `curl` | any (built into Windows 10+) | Shows which GitHub login a Copilot token belongs to |
| A Claude account or Anthropic API key per profile | | `claude` provider |
| A ChatGPT account or OpenAI API key per profile | | `codex` provider |
| Git | any | Source control |
| Python 3 | any | Only for `.\scripts\p2p.ps1 live-test` |
| Internet access: outbound UDP, or at least HTTPS (443) | | Internet mode: direct QUIC when UDP works, otherwise via the iroh relays over HTTPS |

You only need the tools and credentials for the providers you enable. Rust crates
(`tokio`, `serde`, `clap`, `copilot-sdk`, ...) are downloaded by Cargo, and the
Claude and Codex CLIs are bundled inside their npm packages. Builds of this repository don't
download the Copilot runtime that `copilot-sdk`'s build script otherwise fetches:
`COPILOT_SKIP_CLI_DOWNLOAD` in `.cargo/config.toml` turns that off for every build, since
Proofkin starts the Copilot CLI you installed (`COPILOT_CLI_PATH`, else `copilot` on `PATH`).

## Setup on Windows

### 1. Rust toolchain

Pick **one** option. Option A is lighter (no Visual Studio) and is what this project was
developed with.

#### Option A: GNU toolchain + MinGW-w64 (recommended, no Visual Studio)

1. Install Rust with the GNU host as default (PowerShell):

   ```powershell
   Invoke-WebRequest https://win.rustup.rs/x86_64 -OutFile "$env:TEMP\rustup-init.exe"
   & "$env:TEMP\rustup-init.exe" -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal
   Remove-Item "$env:TEMP\rustup-init.exe"
   ```

   This installs to `%USERPROFILE%\.cargo\bin` and adds it to your user `PATH`.

2. Add lint/format components:

   ```powershell
   rustup component add clippy rustfmt
   ```

3. Install MinGW-w64 (provides `dlltool`, `gcc`, `ld`):

   ```powershell
   winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
   ```

   winget adds `...\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_*\mingw64\bin` to your
   user `PATH`.

#### Option B: MSVC toolchain

1. Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   with the **Desktop development with C++** workload (MSVC + Windows SDK):

   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

2. Install Rust with the default (MSVC) host, then add components:

   ```powershell
   winget install --id Rustlang.Rustup -e
   rustup default stable-x86_64-pc-windows-msvc
   rustup component add clippy rustfmt
   ```

### 2. Node.js (for `claude` / `codex`)

```powershell
winget install --id OpenJS.NodeJS.LTS -e
```

### 3. GitHub Copilot CLI and GitHub CLI (for `copilot`)

```powershell
winget install --id GitHub.Copilot -e
winget install --id GitHub.cli -e
gh auth login                       # once per GitHub account you want agents to use
gh auth login --hostname mycorp.ghe.com   # e.g. a GitHub Enterprise Cloud account
```

You don't need to sign in to the `copilot` CLI itself; each agent signs in its own instance
(see [Accounts and profiles](accounts-and-profiles.md)). Proofkin finds `copilot` on `PATH`;
set `COPILOT_CLI_PATH` to use a different binary.

Proofkin's Copilot SDK speaks protocol v4 of the Copilot CLI, and only v4, so the CLI must
be one that speaks it; `proofkin doctor` shows the protocol of the CLI agents would use and
whether it matches. The CLI updates itself, and keeps earlier versions a while:

- **An older CLI** (protocol v3, e.g. 1.0.112), such as one that `COPILOT_CLI_PATH` was set
  to when the CLI got ahead of an earlier proofkin: Proofkin tries the `copilot` on `PATH`,
  then the versions the CLI keeps, newest first, uses the first that speaks v4 and says
  which. Once the `copilot` on `PATH` speaks v4, the pin is no longer needed (Proofkin says
  so): remove `COPILOT_CLI_PATH`. If no CLI here speaks v4, Proofkin says so and what to do:
  update the Copilot CLI (`winget upgrade GitHub.Copilot` or
  `npm install -g @github/copilot@latest`) or remove `COPILOT_CLI_PATH`.
- **A newer CLI** (protocol v5): unless `COPILOT_CLI_PATH` is set, Proofkin uses the newest
  version it keeps that speaks v4, and says which.

### 4. Open a new terminal

Open a new terminal (or restart VS Code) so the updated `PATH` is picked up.

## Setup on Linux / macOS

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"
rustup component add clippy rustfmt
```

You also need a C linker (`build-essential` on Debian/Ubuntu, `xcode-select --install` on
macOS), Node.js 18+, and the Copilot CLI (`npm install -g @github/copilot` or your package
manager). On Linux the Copilot SDK also needs OpenSSL 3 development files (`libssl-dev`).

## Install the bridge (Claude and Codex SDKs)

```powershell
cd bridge
npm install
```

(From a source checkout the bridge is used in place. Installed binaries use
`proofkin setup` instead, which writes the same bridge to `~/.proofkin/bridge`.)

## Releasing

The upstream repository `mcbelton/proofkin` is protected: [automatic releases](releases.md)
and `proofkin release publish` refuse it unless the boss's owner
[allowed its releases](releases.md#releasing-a-protected-repository). Reading notes needs no
permission.

**Letting the boss release Proofkin.** Proofkin's owner can turn the release flow on for
Proofkin itself instead of running the release script. It is the owner's choice, and nothing in
the repository turns it on. At the owner's terminal, on one boss:

```powershell
proofkin release auto on --repo mcbelton/proofkin --allow-protected --workflow ci --workflow windows --workflow ux --profile boss
```

The profile's GitHub account needs the `admin` or `maintain` role there, and the command asks
for a typed confirmation ([the rules](releases.md#releasing-a-protected-repository)).
Each [`--workflow`](releases.md#turning-it-on) names one that must pass on the bump's merge
commit before the tag.

To give the release the notes prepared for a version, keep them on the boss before it starts:

```powershell
proofkin release notes set --repo mcbelton/proofkin --version v1.2.4 --file notes.md --profile boss
```

`release notes show` and `release notes clear` print and remove them
([preparing the notes](releases.md#preparing-the-notes)). The flow publishes the notes of exactly
the version it releases, then lists the merged pull requests they don't name.

The flow then goes through [its stages](releases.md#the-stages-of-a-protected-repositorys-release)
by itself: the version bump and its pull request, the named workflows on the merge commit, the
notes with every merged pull request they don't name added, the tag and the release with its
assets, the upgrade of the boss and of the agents of the same machine, and then the set counts as
released and the backlog goes on. An agent that is busy, away or on hold upgrades later.

**To turn it off, also in the middle of a release:**

```powershell
proofkin release auto off --repo mcbelton/proofkin --profile boss
```

It takes effect at once. The release stops before its next write, and its card says what was
already done, such as a tag. Allowing it again continues from that stage.

The rest of this section describes the steps by hand.

`proofkin release notes --repo mcbelton/proofkin` lists what was merged since the last
release; saved as knowledge, it feeds the built-in `release` playbook, where a peer drafts
the notes and the version, you sign off on them, and the version bump (`Cargo.toml` and
`Cargo.lock`'s lines for Proofkin) merges once its CI passes. On your own fork,
`proofkin release publish` tags the bump's merge commit, but only once CI, the Windows tests and the
[UX check](web-ui.md#the-ux-check) passed on that commit (its `ux` aggregate, which passes only when
every shard did): a failed or unfinished ux run holds the
release as a failed CI check does, and when it finds no ux run on that commit it says so
("ux has no run on commit …") and tags nothing, so nothing is published. The tag starts
GitHub Actions
([.github/workflows/release.yml](../.github/workflows/release.yml)), which builds Windows,
Linux and macOS binaries, each serving the web UI's scripts
[bundled and minified](#the-web-uis-bundle), and publishes their archives, each Windows build's
`proofkin.pdb` in an archive of its own (`proofkin-<target>-symbols.zip`, for
[stacks from a hung agent](troubleshooting.md#getting-a-stack-from-a-hung-agent); the install scripts and
`--upgrade` never take it), the install scripts, and a `SHA256SUMS` file covering them all.
The workflow also attests every archive's build provenance with GitHub artifact
attestations (`actions/attest-build-provenance`, signed with the workflow's identity
through Sigstore) and publishes the bundle as `ATTESTATIONS.jsonl`, which `SHA256SUMS`
covers too. Upgrades refuse an archive that this repository's `release.yml` didn't attest
for its tag (see [Install](install.md)), so the attest step
must stay in the publish job, and a mirror must copy `ATTESTATIONS.jsonl` with the
archives.
The same tag builds the [container image](web-ui.md#host-on-a-vps-container-image) for amd64 and
arm64, smoke-tests it and pushes it as `ghcr.io/mcbelton/proofkin:<version>` (and `latest`
unless it's a pre-release).
`release publish` waits for that build, checks every asset against `SHA256SUMS`, and sets
the release's title (`Proofkin v0.52.0`), the accepted notes and **Latest**:

```powershell
proofkin release notes --repo acme/proofkin --profile boss | proofkin kb add release-changes - --profile boss
proofkin playbook show release --set peer=alice --set folder=proofkin > release.plan  # then /plan release.plan in the boss
# once the bump merged and CI, the Windows tests and ux passed on its merge commit, with the accepted notes in notes.md:
proofkin release publish v0.52.0 --notes notes.md --repo acme/proofkin --profile boss
```

Pushing a version tag yourself starts the same build, without the checks or the notes:

```powershell
# bump version in Cargo.toml first
git tag v0.1.1; git push origin v0.1.1
```

A lead can run these steps for a batch, each with your approval, and then upgrade
the peers and run the batch's live checks on them (see
[Releasing a batch](lead-sessions.md#releasing-a-batch)).

On pushes to `main` and on pull requests, [.github/workflows/ci.yml](../.github/workflows/ci.yml)
runs fmt, clippy and the tests on Linux, and builds and smoke-tests the container image (on
pull requests only when what it is built from changed). On Linux, `test-build` makes one
nextest archive and lists the tests. Three runners share the archive, split by the last
recorded times from `main` or by count. The required `test` job checks the claims and
checks that the three JUnit files together cover each listed test exactly once (#3503).
A pull request that changes only files under `.proofkin/skills/` runs just the tests that read
them (see [How long CI takes](troubleshooting.md#how-long-ci-takes)). A version bump's pull
request, whose whole diff is the package's own version line in `Cargo.toml` and `Cargo.lock`,
skips the tests on both systems, the image and the latency check, and `test` and `test-windows`
report on `fmt-clippy` alone; `main` runs everything on its merge commit before the tag (same
page, #4838).

On pull requests labeled `windows`,
the same `ci` run also runs the checks on Windows, so a push makes one run. A pull request
opened with the label gets them from windows.yml's own run for the label alone: `ci` skips
them as it opens, so the two runs don't cancel each other and leave a cancelled check.
[.github/workflows/windows.yml](../.github/workflows/windows.yml) runs them on its own on pushes
to `main`, nightly at 03:00 UTC, on manual dispatch, and when the `windows` label is added to
a pull request (runs named **Windows tests: …**). Wherever the Windows tests run, `ci`'s call
too, `test-windows-build` builds them once and they run in five parts at once (#2059, #2883,
#4336, #4567): `test-windows (part 1)` to
`test-windows (part 5)` each run a fifth of the tests from that build, split by the time each
test took in `main`'s latest Windows run, so the parts have about the same work (a test without
a recorded time counts the median), and fmt and clippy run once, in
`fmt-clippy`. A part compiles nothing, so its 50 minutes are for its tests.
`test-windows-times` hands the build the recorded times, which
`test-windows` saves from every part's JUnit results and `save-test-times` keeps in the
Actions cache from `main` only; until a run on `main` has recorded them, the parts split the
tests by name (nextest's `--partition count:K/5`). On a pull request or batch branch, a newer
run cancels an older run's `test-windows-times`, and the older run's build and parts then don't
start, so they can't cancel the newer run's. Then
the `test-windows` job checks the claims on every part's JUnit results, with the same report,
step summary and `evidence-report-windows` artifact as the one job that ran them all before,
so a check named `test-windows` still stands for all of them. It runs whatever the parts
ended with and fails unless the build, every part and `fmt-clippy` passed: a failed, cancelled or
skipped part fails it, except on the pull requests above that skip the tests. GitHub adds its
check run only
once every part finished, so on a pull request and on a merge-queue batch branch
`wait-for-test-windows` keeps a check of the
run in progress until `test-windows` is on it: a boss on an earlier release, or a merge that
reads only the head's checks, never finds them all passed in between. The boss waits for every
part and then for `test-windows` before it merges a pull request its step labeled `windows`
([the checks a label starts](pull-request-steps.md#labeled-checks)). windows.yml's `report-failure` and
`close-failure-issue` jobs follow `test-windows`: a failure on `main` or in the nightly run
opens or updates the issue **Windows CI is failing on main**, and the next pass on `main`
closes it with a comment linking that run and its commit. Only a pass on `main`'s current head
closes it: a pass on an older commit, whose run started earlier and ended later, only comments
that main has moved on (#2779). In the same way, a failure of
`ci`'s tests or image on `main` opens or updates **CI is failing on main**, with the failing
tests, and the next pass closes it. `whole-page.yml`, which runs the web UI's whole-page tests
at 00:30 and 12:00 UTC on pushes to `main` and nightly, never on pull requests, does the same
with **Whole-page clock check is failing on main** (#3612). A job GitHub cancelled at its time
limit on `main` opens or updates these issues too, and a person's cancellation doesn't
(#3120). Each of these issues, and the UX check's ([The UX
check](web-ui.md#the-ux-check)), opens labeled `P0`, the first of the repository's priority labels
(`P0` to `P4`; severity is `Sev1` to `Sev4`): take it before other work. CI caches the
compiled dependencies and runs the tests with cargo-nextest; see
[How long CI takes](troubleshooting.md#how-long-ci-takes).

## Verify the setup

```powershell
rustc --version          # 1.94 or newer
rustup show              # active toolchain, e.g. stable-x86_64-pc-windows-gnu
cargo clippy --version
dlltool --version        # Windows Option A only
node --version           # v18 or newer
copilot --version
cargo build              # first build downloads crates (several minutes)
cargo test
```

## Test

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```

The tests use a fake executor and a fake bridge ([tests/fixtures/fake_bridge.mjs](../tests/fixtures/fake_bridge.mjs)),
so they need Node.js but no LLM credentials. The multi-agent tests run real iroh QUIC
endpoints on localhost in local mode, so they need no internet.
`.\scripts\p2p.ps1 live-test` runs the end-to-end test over the internet.

Use the shared `wait()` helper only for integration test timeouts that bound waiting for
an expected result. The limit defaults to 300 seconds; set `PROOFKIN_TEST_WAIT_SECS` to
override it in nonnegative whole seconds. A passing test continues as soon as the result
arrives. Keep timeouts that check absence or timing fixed, with a comment explaining why.

### Where a new web UI test goes

Put a new Rust test of the web UI in the file of its area under `tests/ui/` (for example
`tests/ui/schedules.rs` for schedules). `tests/ui.rs` includes each area file at the top level,
so every test stays `ui::<test>` and the names in the claims and workflows keep working. Helpers
that several areas use are in `tests/ui/support.rs`; one that only a single area's tests use
stays in that area's file. If no area fits, add a file with a descriptive area name, such as
`tests/ui/<area>.rs`, and include it from `tests/ui.rs` the way the others are (the
`#[cfg(false)] mod` line for rustfmt, and the `include!` line). Keep each area file
below 6,000 lines: when one nears it, split it by what its tests are about.
`tests/ui_size.test.cjs` fails when an area file reaches that, or when
`tests/ui.rs` grows past 900 lines. CI runs it through a test in `tests/evidence.rs`.

## Browser tests on a worker

The node tests and `cargo test` above don't open a browser. The web UI's browser tests are
Playwright's, in `e2e/` ([The UX check](web-ui.md#the-ux-check)), and CI runs them in
shards. A worker can run the ones a step's change touches, if its owner gives it a folder check for
them (issue [#5195](https://github.com/mcbelton/proofkin/issues/5195); it applies once a
release has the check, and no worker has it until its owner adds it):

```powershell
proofkin share add proofkin D:\src\proofkin --access full --worktrees `
  --check test="cargo test --locked" --check e2e="node scripts/e2e-changed.mjs" --profile alice
```

It runs the specs the change adds or edits, and at most 6 that its table names for changed files
of `ui/`, and passes at once when there are none. It needs Node.js 22.12 or later, `git`, the Rust
toolchain, and the network when a package or the browser is missing. `proofkin doctor` says
whether it can run. [Giving a worker the UX check](web-ui.md#giving-a-worker-the-ux-check) has the
rest: what it sets up, its limits, how it fails, and what a run keeps of it.

## Evidence-driven development

This section is about how Proofkin itself is built. To run EDD on your own projects with
a team of agents, see [Evidence-driven development with agents](evidence-driven-development.md).

Debug builds and tests keep only line tables for Proofkin's own code, so backtraces still name
the file and line, and omit dependency debug information, to use less disk space and link
faster. To step through code with its variables in a debugger, restore full debug information
for one build with `cargo build --config 'profile.dev.debug=true' --config 'profile.dev.package."*".debug=true'`
(`profile.test` for `cargo test`). To set up a Windows worker so this repository's checks run
faster (a Defender exclusion or a Dev Drive, sccache, rust-lld), see
[Faster builds on a Windows worker](troubleshooting.md#faster-builds-on-a-windows-worker).

Every behavior Proofkin promises is written down as a **claim**, with the evidence that
proves it: unit and integration tests, and checks from the live internet test. Claims live
in [evidence/claims.json](../evidence/claims.json) and in files of their own in
[evidence/claims/](../evidence/claims/), one per change, named `<issue>-<name>.json` (such as
`evidence/claims/1051-claims-per-change.json`) with the same `claims` list. For example:

```json
{ "id": "AUD-1", "claim": "Every task a peer asks an agent to run is recorded ... without the prompt text.",
  "tests": ["lib::audit::records_outcomes_without_the_prompt", "agents::delegation_needs_permission_and_respects_the_hourly_limit"],
  "live":  ["worker2 audited the refused request from worker1", "audit logs hold no prompt text"] }
```

[scripts/evidence.py](../scripts/evidence.py) runs the gates and the tests, matches each result
to the claims of every claims file and writes a report. It gives the tests a temporary
Proofkin home so they can
run their own checks even when the harness holds a check slot, and sets
`PROOFKIN_RESOURCE_FLOORS=off` so they don't wait on the machine's resources (see
[Resource floors](accounts-and-profiles.md#resource-floors)). If you run `cargo test`
directly as a share check for this repository, give the tests a separate `PROOFKIN_HOME`.

Run the harness with:

```powershell
.\scripts\p2p.ps1 evidence         # fmt, clippy, tests -> claims (no credentials; what CI runs)
.\scripts\p2p.ps1 evidence -Live   # also the live internet test with real Copilot (needs gh sign-in)
# report: target\evidence\report.md (+ report.json, raw logs in target\evidence\logs)
```

It fails when a gate fails, any claim has missing or failing evidence, or a test or live
check proves no claim. Every claim needs evidence, and every test must prove a claim. Before
it runs anything, it checks that every claim has an `id` of its own across all the claims
files: two claims with the same id (as two pull requests can each add with the next free id,
and git merges without a conflict) fail it with a `DUPLICATE CLAIM ID` line for each, naming
the id, its file and the start of the claim, and a claim with a missing or empty id fails it
with `CLAIM WITHOUT ID`; renumber one and run it again. `python scripts/evidence.py --ids-only`
runs only that check, and `--test-output FILE` matches the claims against a saved
`cargo test` output, or a JUnit file of cargo-nextest, instead of running the tests. Given
once for each part of the tests' results, it matches the claims on all of them: a test that
failed in any part failed, and a file it can't read (missing, or a JUnit file cut short) fails
the tests with a `NO TEST RESULTS` line naming it (`unread_test_outputs` in `report.json`).
For an exact split, also pass `--test-list FILE`, the output of `cargo nextest list --profile
evidence --message-format json`. A missing, extra or repeated test in the combined JUnit
files fails the gate even if every claim is proven.
`--partition count:1/2` runs only that part of the tests, with nextest's `--partition`, and
matches no claims, as no part's results prove them all; `--gate NAME=RESULT` reports a gate
that ran elsewhere, which passed only if `RESULT` is `success` (#2059). `--partition time:1/5
--times FILE` splits the tests by the times in `FILE` instead, the longest first, each to the
part with the least time so far, a test without a time counting the median, and runs only
the first part's (#2883); without `FILE`, or without a time for any test, it splits them by
name, as `count:1/5`. To build the tests once for all the parts, as CI's Windows tests do
(#4567), run `cargo nextest archive --locked --archive-file DIR/tests.tar.zst`, then `--split 5
--archive DIR --times FILE`, which lists the tests and writes each part's split to `DIR`; then
`--partition time:1/5 --archive DIR` runs the first part from `DIR` without compiling or listing
them. `--save-times FILE`, with `--test-output`, writes each test's time from
nextest's JUnit files to `FILE` for `--times`, and nothing when one of them can't be read.
`--part-time FILE`, with `--test-output` and once for each part in order, lists how long each
part's test step took of its timeout in the report and `summary.md`; with `--ref
refs/heads/main`, a line names the slowest part when it took over 80% of its timeout
([how long CI takes](troubleshooting.md#how-long-ci-takes), #4336). Where
[cargo-nextest](https://nexte.st/) is installed, as in CI, the harness runs the tests with it
(each test in a process of its own, the test files in parallel; a test still running after 5
minutes is ended and fails) and reads its results under
the same test ids; elsewhere, or with `--cargo-test`, it runs `cargo test`. The report lists
the 10 slowest tests (**Slowest tests**; `slowest_tests` in `report.json`) when nextest
timed them. When
a test fails, the output also lists each failed test as `TEST FAILED` with its id and
the first 30 lines of its output (if the tests didn't build, the last 40 lines of the test
log), and `report.json` (`failed_tests`) and `report.md` list them too. CI keeps the whole
report as an artifact and puts `summary.md` on the run's summary page: ci.yml's `test` job as
`evidence-report`, and windows.yml's `test-windows` job as `evidence-report-windows`, made
from every part's JUnit file (`--test-output` once for each) with
`fmt-clippy`'s results as its fmt and clippy gates (`--gate`). The summary has the gates, the
claims counted by status with only the unproven ones in full, the failed and 10 slowest tests
and how many tests prove no claim. The whole report no longer fits GitHub's 1024 KB limit for
a step summary, so the workflows cut `summary.md` at 1000 KB too, with a note saying so.

Workflow for a change:

1. Write the claim first (what will be true), in a new claims file of the change's own,
   `evidence/claims/<issue>-<name>.json`, with an id no other claim uses. Leave
   `evidence/claims.json` as it is: claims there stay where they are, but a change that adds
   to its end conflicts with every other pull request that does. To change what an existing
   claim says, edit it where it is.
2. Add the tests (and a live check in `scripts/live_test.py` if it involves real peers or
   providers) and list them under the claim. Test ids are `<target>::<path>` as printed by
   `cargo test`, without `::tests` (`lib::...`, `bin::...`, or the file name in `tests/`).
   A live check that needs something not everyone has is listed as
   `{"check": "<name>", "needs": "<VARIABLE>"}`: it counts only while that variable is set,
   as `PROOFKIN_LIVE_WORKIQ` is for the Work IQ checks of `scripts/live_workiq.py`.
   For a change to `ui/`, run `node scripts/page-tests.mjs`
   ([scripts/page-tests.mjs](../scripts/page-tests.mjs)) too: every test of the page that needs
   nothing but node, in about two minutes and without a build.
3. Implement until `.\scripts\p2p.ps1 evidence` passes. Run with `-Live` before a release.
4. Document it. A feature's long description goes in a page of its own in `docs/` (like
   [docs/stand-in.md](stand-in.md)), linked from the README with a sentence or two,
   rather than growing the README's shared sections, which every pull request would then
   change.
5. Keep the report (`target\evidence\report.md`) with the PR or release as its evidence.

The web UI's node tests (`tests/*.test.cjs`, each run by a test in `tests/ui.rs`) load
the page's script through one loader, [tests/app-loader.cjs](../tests/app-loader.cjs), never by
reading it or picking out its functions themselves. The script is in parts, `ui/app/*.js`, one
per panel or section, which the page gets as one classic script, `/app.js`: `src/ui.rs` joins
them with `concat!` in their names' order (a new part goes in that list too), and the first
part's `"use strict"` covers them all. `loadApp(sandbox, ...code)` gives the sandbox every
top-level `function` of every part (declared in strict mode, none of the page's own code run;
a stack names the part's file and line), then runs `code`, the pieces the test needs: a
section (`slice(start, end)`) or a statement (`statement("let draftTree")`), found in
whichever part holds it. A function the test runs can then call any helper app.js declares,
so a new helper needs no change in the tests. Define fakes after it
(`Object.assign(loadApp({}), { api })`), and write app.js's top-level helpers as `function`
declarations, not `const` arrows, which the loader doesn't see.

### The web UI's bundle

A release build serves the page's scripts bundled and minified, with source maps beside them;
a development build serves each script on its own, as above. The scripts the bundle holds are
the `<script>` tags between `<!-- bundled: scripts -->` and `<!-- /bundled -->` in
`ui/index.html`, in that order, so a new script's tag goes between them and needs nothing
else. [scripts/bundle-ui.mjs](../scripts/bundle-ui.mjs) joins them in that order into a few
files, never wrapped or made modules, so they share one global scope as before; neighbours that
run strict (a top-level `"use strict"`) share a file, and so do sloppy ones. esbuild, the
version `ESBUILD_VERSION` pins in `release.yml`, `ci.yml` and `ux.yml`, minifies each file into
`target/ui-bundle` (`bundle-1.js`, `bundle-1.js.map`, …, and `scripts.txt`, their order); the
script installs it under `target/` the first time. `cargo build` with
`PROOFKIN_UI_BUNDLE=target/ui-bundle` embeds that folder: the page then loads `/bundle-1.js`
and the rest in place of the marked tags, and the browser's tools show the original files and
lines through the maps. Without `PROOFKIN_UI_BUNDLE` nothing changes. To try a release's page
locally:

```powershell
$env:ESBUILD_VERSION = "0.25.5"; node scripts/bundle-ui.mjs
$env:PROOFKIN_UI_BUNDLE = "target/ui-bundle"; cargo build --release --locked
```

CI runs the bundle script on every pull request, the release workflow bundles before it
builds the binaries and the container image (into `ui-bundle`, as `.dockerignore` leaves out
`target/`, named by the image's `PROOFKIN_UI_BUNDLE` build argument), and the
[UX check](web-ui.md#the-ux-check) builds its test agent with the bundle, so
its browser tests run against the page a release serves. After esbuild, the script measures a
first load (#3183): the bundles and the other files the page loads (such as `app.css`, not
source maps), each brotli-compressed as `src/ui/compress.rs` sends it. It prints what each
sends, and fails, in each of those workflows, when they come to more than 1 MB
(`FIRST_LOAD_BUDGET`). The Rust tests in `src/ui/page_load.rs` measure the same targets on
the served page: what a first load sends, that a repeat visit sends no static bytes, and that
API JSON is compressed. `cargo test --locked --lib ui::page_load -- --nocapture` prints each
file's bytes, for the source files or, built with `PROOFKIN_UI_BUNDLE`, for the bundle, which
must then fit in 1 MB. The Rust tests use a small bundle in
`tests/fixtures/ui-bundle`;
[tests/bundle_ui.test.cjs](../tests/bundle_ui.test.cjs) checks the grouping and the source
maps with a stand-in for esbuild.
