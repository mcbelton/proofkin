//! End-to-end UX tests (#1038). A folder's `e2e` check runs its Playwright tests headless,
//! and the worker keeps what they found in its signed evidence: each test's result, its
//! screenshots, a trace or video of each failure, and the accessibility violations axe
//! reported. The built-in `e2e` skill and `e2e.plan` playbook have a model write such tests.
//!
//! The check writes Playwright's JSON report to a file of the worker's, outside the folder
//! (`PLAYWRIGHT_JSON_OUTPUT_FILE`), which [`parse`] reads. Attachments are read only from
//! inside the folder the check ran in. A file's hash is in the signed record; its bytes travel
//! with it unsigned and are saved apart with the run (see [`save_files`]).
//!
//! A model at work runs one spec of its change the same way ([`run_spec`], #5195), and is told
//! what failed and where in its workspace the files are.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check_slots::CheckSlots;
use crate::evidence::{CheckOptions, CheckProgress, CheckResult, sha256_hex};

/// The check's name: a folder check named so is run as Playwright tests.
pub const CHECK: &str = "e2e";
/// What a folder's bare `--check e2e` runs.
pub const DEFAULT_COMMAND: &str = "npx playwright test --reporter=line,json";
/// The attachment name of a test's axe results (`testInfo.attach("accessibility", ...)`).
pub const ACCESSIBILITY: &str = "accessibility";
/// Where a saved run keeps the files, by hash.
const FILES_DIR: &str = "e2e";

/// The lockfile a check that runs [`CHANGED_SCRIPT`] installs Playwright by, in its folder.
pub(crate) const LOCKFILE: &str = "e2e/package-lock.json";
/// The script that runs only a change's browser tests (#5195).
const CHANGED_SCRIPT: &str = "e2e-changed.mjs";
/// The environment variable that tells [`CHANGED_SCRIPT`] the commit a step started from.
const BASE_ENV: &str = "E2E_BASE";
/// The one that has it run a single spec, by its file's name.
const ONLY_ENV: &str = "E2E_ONLY";
/// Where the specs it runs are, in its folder.
const SPECS_DIR: &str = "e2e/tests";
/// Where Playwright leaves their screenshots and traces. It empties it as it starts.
const RESULTS_DIR: &str = "e2e/test-results";
/// How it exits without a test's result, as its `EXIT` has it: something in the repository to
/// fix, what the machine lacks, and the time limit.
const EXIT_INVALID: i32 = 2;
const EXIT_MACHINE: i32 = 75;
const EXIT_STOPPED: i32 = 124;
/// How its last line starts when the test agent doesn't compile: it then exits with Cargo's own
/// status, which alone doesn't say so.
const NOT_BUILT: &str = "The test agent didn't build";
/// The longest a spec's name may be.
pub(crate) const MAX_SPEC_NAME: usize = 200;
/// Characters a spec's answer gives its failed tests, after the first.
const FAILURES_KEPT: usize = 8_000;
/// The most screenshots of tests that passed it lists.
const PASSED_SHOTS: usize = 20;

const MAX_LOCKFILE: u64 = 8 << 20;
const MAX_SCREENSHOT: u64 = 2 << 20;
const MAX_RECORDING: u64 = 8 << 20;
/// All of a report's files together, so the result stays a reasonable message.
const MAX_FILES_TOTAL: u64 = 16 << 20;
const MAX_REPORT: u64 = 64 << 20;
const MAX_TESTS: usize = 1_000;
const MAX_VIOLATIONS: usize = 500;
const MAX_ERROR: usize = 2_000;
const MAX_ERRORS: usize = 20;

/// How a test ended. Ordered as the web UI lists them: failures first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Failed,
    /// It failed, then passed on a retry.
    Flaky,
    Passed,
    Skipped,
}

/// One test of one project (browser, or theme).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eTest {
    /// Its describe blocks and title, joined by " › ".
    pub title: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub status: Status,
    pub millis: u64,
    /// The first error of its failing attempt, redacted and clipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Its screenshots, by the hash of a file of the report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<String>,
    /// A failure's trace and video, by hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
}

/// An accessibility violation axe reported in a test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub test: String,
    /// axe's rule id, e.g. `color-contrast`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<String>,
    pub help: String,
    /// How many elements break the rule.
    pub nodes: usize,
}

/// A screenshot, trace or video.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eFile {
    pub sha256: String,
    pub name: String,
    pub content_type: String,
    pub bytes: u64,
    /// Its bytes in base64, while it travels with the record: not signed (its hash is), and
    /// saved apart with the run (see [`save_files`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

/// What one `e2e` check's tests found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eReport {
    pub check: String,
    pub tests: Vec<E2eTest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<Violation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<E2eFile>,
    /// Errors outside any test (e.g. a config that doesn't load).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// Attachments left out: too large, or over the report's total.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: u32,
    /// More tests or violations than a report keeps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl E2eReport {
    /// Leaves the files' bytes out (they aren't signed).
    pub fn drop_data(&mut self) {
        for file in &mut self.files {
            file.data = None;
        }
    }

    pub fn count(&self, status: Status) -> usize {
        self.tests.iter().filter(|t| t.status == status).count()
    }

    /// The tests as the web UI lists them: failed, flaky, passed, skipped.
    pub fn sorted(&self) -> Vec<&E2eTest> {
        let mut tests: Vec<&E2eTest> = self.tests.iter().collect();
        tests.sort_by_key(|t| t.status);
        tests
    }

    pub fn file(&self, sha256: &str) -> Option<&E2eFile> {
        self.files.iter().find(|f| f.sha256 == sha256)
    }

    /// "3 passed, 1 failed, 1 flaky; 2 accessibility violations".
    pub fn tally(&self) -> String {
        let mut parts = Vec::new();
        for (status, word) in [
            (Status::Passed, "passed"),
            (Status::Failed, "failed"),
            (Status::Flaky, "flaky"),
            (Status::Skipped, "skipped"),
        ] {
            let n = self.count(status);
            if n > 0 || status == Status::Passed {
                parts.push(format!("{n} {word}"));
            }
        }
        let mut text = parts.join(", ");
        if !self.violations.is_empty() {
            text += &format!(
                "; {} accessibility violation{}",
                self.violations.len(),
                if self.violations.len() == 1 { "" } else { "s" }
            );
        }
        text
    }

    /// Its lines in a task's evidence summary: the tally, then each failure.
    pub fn summary_markdown(&self) -> String {
        let mut text = format!(
            "**End-to-end tests** (`{}`): {}\n",
            self.check.replace('`', "'"),
            self.tally()
        );
        for test in self
            .sorted()
            .into_iter()
            .take_while(|t| t.status == Status::Failed)
            .take(10)
        {
            let project = test
                .project
                .as_ref()
                .map(|p| format!(" [{p}]"))
                .unwrap_or_default();
            let error = test
                .error
                .as_deref()
                .and_then(|e| e.lines().find(|l| !l.trim().is_empty()))
                .map(|e| format!(": {}", e.trim()))
                .unwrap_or_default();
            text += &format!("- ❌ {}{project}{error}\n", test.title);
        }
        text
    }
}

/// The path of [`CHANGED_SCRIPT`] in `command`, if it runs it.
pub(crate) fn changed_script(command: &str) -> Option<&str> {
    command
        .split_whitespace()
        .map(|word| word.trim_matches(['"', '\'']))
        .find(|word| word.rsplit(['/', '\\']).next() == Some(CHANGED_SCRIPT))
}

/// What a step's check `command` runs with when the step started from commit `start`: a run of
/// [`CHANGED_SCRIPT`] is told it, so that it runs the browser tests of the step's own change, not
/// those of the steps it continues too. Any other check gets nothing, as its own tests may run
/// that script in other repositories.
pub(crate) fn step_environment(command: &str, start: Option<&str>) -> Vec<(String, String)> {
    start
        .filter(|_| changed_script(command).is_some())
        .map(|start| (BASE_ENV.to_owned(), start.to_owned()))
        .into_iter()
        .collect()
}

/// The exact Playwright version [`LOCKFILE`] of `folder` asks for, or what is wrong with the
/// file. It only reads the file.
pub(crate) fn locked_playwright(folder: &Path) -> Result<String> {
    let path = folder.join(LOCKFILE);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("{LOCKFILE} is missing"),
        Err(e) => bail!("{LOCKFILE} can't be read: {e}"),
    };
    if !meta.is_file() {
        bail!("{LOCKFILE} isn't a file");
    }
    if meta.len() > MAX_LOCKFILE {
        bail!("{LOCKFILE} is over {} MiB", MAX_LOCKFILE >> 20);
    }
    let bytes = std::fs::read(&path).with_context(|| format!("{LOCKFILE} can't be read"))?;
    let lock: Value =
        serde_json::from_slice(&bytes).with_context(|| format!("{LOCKFILE} isn't valid JSON"))?;
    // npm 7 and later list packages by folder; npm 6 listed dependencies by name.
    let package = lock["packages"]
        .get("node_modules/@playwright/test")
        .or_else(|| lock["dependencies"].get("@playwright/test"))
        .with_context(|| format!("{LOCKFILE} doesn't lock @playwright/test"))?;
    package["version"]
        .as_str()
        .filter(|version| is_exact_version(version))
        .map(str::to_owned)
        .with_context(|| format!("{LOCKFILE} gives no exact version of @playwright/test"))
}

/// Whether `version` is one version (`1.55.0`, `1.56.0-beta-1`), not a range.
fn is_exact_version(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|pre| {
            !pre.is_empty()
                && pre
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        })
}

/// Runs check `name` (`command`) in `dir` as [`crate::evidence::run_check_live`] does, sending
/// its output to `live` as it comes. A check named [`CHECK`] runs with Playwright's JSON
/// report going to a file of the worker's, and what it found comes back with the result.
pub(crate) async fn run(
    name: &str,
    command: &str,
    dir: &Path,
    timeout: Duration,
    live: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    progress: impl FnMut(CheckProgress),
) -> (CheckResult, Option<E2eReport>) {
    let slots = CheckSlots::for_user();
    let options = CheckOptions {
        live,
        ..Default::default()
    };
    let slots = slots.as_ref();
    let (result, _, found) = run_in(slots, name, command, dir, timeout, options, progress).await;
    (result, found.map(|(report, _)| report))
}

/// A folder of the worker's for one report, removed with this, also when the run is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Option<Self> {
        let name = format!("proofkin-e2e-{}", uuid::Uuid::new_v4().simple());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).ok()?;
        Some(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`run`] in a slot of `slots`, with `options`: also how long it waited for the slot, and where
/// the report's files are.
async fn run_in(
    slots: Result<&CheckSlots, &anyhow::Error>,
    name: &str,
    command: &str,
    dir: &Path,
    timeout: Duration,
    mut options: CheckOptions,
    progress: impl FnMut(CheckProgress),
) -> (
    CheckResult,
    Option<Duration>,
    Option<(E2eReport, Locations)>,
) {
    let scratch = (name == CHECK).then(Scratch::new).flatten();
    let report_file = scratch
        .as_ref()
        .map(|scratch| scratch.0.join("report.json"));
    if let Some(file) = &report_file {
        options.env.extend(environment(file));
    }
    let (mut result, waited) =
        crate::evidence::run_check_options(slots, name, command, dir, timeout, &options, progress)
            .await;
    let report = match &report_file {
        Some(file) => match read_report(name, file, dir) {
            Ok(report) => report,
            Err(e) => {
                result.output = format!(
                    "{}\n(Proofkin couldn't read the Playwright report: {e:#})",
                    result.output.trim_end()
                );
                None
            }
        },
        None => None,
    };
    (result, waited, report)
}

/// Whether the check [`CHECK`] among `checks` can run one spec by name: only [`CHANGED_SCRIPT`]
/// reads [`ONLY_ENV`], and any other command would run all its tests.
pub(crate) fn takes_spec(checks: &BTreeMap<String, String>) -> bool {
    checks
        .get(CHECK)
        .is_some_and(|command| changed_script(command).is_some())
}

/// The name of a spec file that is in a folder's [`SPECS_DIR`]: nothing else goes to
/// [`ONLY_ENV`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spec(String);

impl Spec {
    /// The spec `name` of the folder `dir`, or why it is none. It takes what the script's own
    /// `onlySpec` takes, before a slot, a run or a build is spent on it.
    pub(crate) fn find(dir: &Path, name: &str) -> Result<Self, String> {
        let plain = name.len() <= MAX_SPEC_NAME
            && name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.ends_with(".spec.mjs")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !plain {
            return Err(format!(
                "isn't a spec's file name: give one file of {SPECS_DIR} by its name alone, such \
                 as page-scroll.spec.mjs"
            ));
        }
        // By the names in the folder, as a path finds a file in another case on Windows.
        let specs: BTreeSet<String> = std::fs::read_dir(dir.join(SPECS_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".spec.mjs"))
            .collect();
        if specs.contains(name) {
            return Ok(Self(name.to_owned()));
        }
        let has = match specs.len() {
            0 => "no spec".to_owned(),
            _ => specs.into_iter().collect::<Vec<_>>().join(", "),
        };
        Err(format!(
            "isn't a file of {SPECS_DIR} in your workspace, which has {has}"
        ))
    }

    pub(crate) fn name(&self) -> &str {
        &self.0
    }
}

/// How a run of one spec went.
pub(crate) struct SpecRun {
    /// It passed only if the report has its tests, and no failed one and no error.
    pub(crate) result: CheckResult,
    pub(crate) waited: Option<Duration>,
    report: Option<E2eReport>,
    locations: Locations,
}

/// Runs `spec` alone with `command`, the check [`CHECK`] of the folder `dir` ([`takes_spec`]), in
/// a slot of `slots`, as the check itself runs there for a step that started from `start`.
pub(crate) async fn run_spec(
    slots: Result<&CheckSlots, &anyhow::Error>,
    spec: &Spec,
    command: &str,
    dir: &Path,
    timeout: Duration,
    start: Option<&str>,
    progress: impl FnMut(CheckProgress),
) -> SpecRun {
    let mut options = CheckOptions {
        env: step_environment(command, start),
        ..Default::default()
    };
    options.env.push((ONLY_ENV.to_owned(), spec.0.clone()));
    let (result, waited, mut found) =
        run_in(slots, CHECK, command, dir, timeout, options, progress).await;
    if let Some((report, locations)) = &mut found {
        save_attached(report, dir, &mut locations.tests);
    }
    SpecRun::new(result, waited, found)
}

impl SpecRun {
    fn new(
        mut result: CheckResult,
        waited: Option<Duration>,
        found: Option<(E2eReport, Locations)>,
    ) -> Self {
        let (report, locations) = found.unzip();
        let locations = locations.unwrap_or_default();
        result.passed &= locations.more_failed == 0
            && report.as_ref().is_some_and(|r| {
                !r.tests.is_empty() && r.errors.is_empty() && r.count(Status::Failed) == 0
            });
        Self {
            result,
            waited,
            report,
            locations,
        }
    }

    /// What the model is told of it: whether tests failed or none ran, each failed test's error
    /// and files, and the end of the check's output when the report doesn't say what was wrong.
    pub(crate) fn answer(&self) -> String {
        let empty = E2eReport::default();
        let report = self.report.as_ref().unwrap_or(&empty);
        let listed = report.count(Status::Failed) > 0;
        let failed = listed || self.locations.more_failed > 0;
        let tally = report.tally();
        let mut text = match self.result.exit_code {
            _ if self.result.passed => format!("Tests passed: {tally}."),
            _ if failed => format!("Tests failed: {tally}."),
            _ if !report.errors.is_empty() || !report.tests.is_empty() => format!(
                "No test failed, but Playwright did, outside the tests, as when a spec doesn't \
                 load: {tally}."
            ),
            None => "No test's result: the check didn't finish or couldn't start.".to_owned(),
            Some(EXIT_MACHINE) => "Setup failed on this machine, so no test ran. It isn't a \
                                   failed test: don't change the code for it."
                .to_owned(),
            Some(EXIT_STOPPED) => {
                "No test's result: the specs were stopped at the check's time limit.".to_owned()
            }
            Some(EXIT_INVALID) => "No test's result: the check's last line says what to fix in \
                                   the repository. It isn't a failed test."
                .to_owned(),
            Some(0) => "No test's result: the check ended without a report of its tests, so what \
                        ran isn't known."
                .to_owned(),
            Some(_) if self.not_built() => "Setup failed, so no test ran: the test agent didn't \
                                            build. It isn't a failed test."
                .to_owned(),
            Some(_) => "No test's result: the check failed without a report of its tests, so \
                        whether any ran or failed isn't known."
                .to_owned(),
        };
        text.push('\n');
        if self.locations.more > 0 {
            text += &format!(
                "\nThat counts the first {MAX_TESTS} tests. Of the {} after them, {} failed.\n",
                self.locations.more, self.locations.more_failed
            );
        }
        for error in &report.errors {
            text += &format!("\n- outside the tests: {}\n", indented(error));
        }
        self.add_failures(report, &mut text);
        self.add_passed_screenshots(report, &mut text);
        if self.locations.unlisted > 0 {
            text += &format!(
                "\n{} more attachments are too large to give here: those saved as files are in \
                 {RESULTS_DIR}.\n",
                self.locations.unlisted
            );
        }
        let mut places = self.locations.tests.iter().flatten();
        if places.any(|place| place.path.is_some()) {
            text += "\nThese files are in your workspace until its browser tests run again.\n";
        }
        if !self.result.passed && !listed {
            text += &format!("\n{}", self.result.output.trim_end());
        }
        crate::redact::redact(text.trim_end()).0
    }

    /// Whether the check's last line says that the test agent didn't compile.
    fn not_built(&self) -> bool {
        let mut lines = self.result.output.lines().rev();
        lines
            .find(|line| !line.trim().is_empty())
            .is_some_and(|last| last.trim_start().starts_with(NOT_BUILT))
    }

    /// Each failed and flaky test, with its error and files.
    fn add_failures(&self, report: &E2eReport, text: &mut String) {
        let tests = report.tests.iter().zip(&self.locations.tests);
        let mut failures: Vec<(&E2eTest, &Vec<Place>)> = tests
            .filter(|(test, _)| matches!(test.status, Status::Failed | Status::Flaky))
            .collect();
        failures.sort_by_key(|(test, _)| test.status);
        let mut left = FAILURES_KEPT;
        for (i, (test, places)) in failures.iter().enumerate() {
            let mut entry = format!(
                "\n- {}: {}",
                match test.status {
                    Status::Flaky => "flaky, it passed on a retry",
                    _ => "failed",
                },
                crate::runs::one_line(&test.title)
            );
            if let Some(project) = &test.project {
                entry += &format!(" [{}]", crate::runs::one_line(project));
            }
            entry += &format!(", in {}\n", crate::runs::one_line(&test.file));
            if let Some(error) = &test.error {
                entry += &format!("  {}\n", indented(error));
            }
            for place in *places {
                let path = place.path.as_deref().unwrap_or("not saved");
                entry += &format!("  {}: {path}\n", place.what);
            }
            let size = entry.chars().count();
            if i > 0 && size > left {
                *text += &format!(
                    "\n…and {} more; their files are in {RESULTS_DIR}.\n",
                    failures.len() - i
                );
                return;
            }
            left = left.saturating_sub(size);
            *text += &entry;
        }
    }

    /// Where the screenshots of the tests that passed are.
    fn add_passed_screenshots(&self, report: &E2eReport, text: &mut String) {
        let tests = report.tests.iter().zip(&self.locations.tests);
        let shots: BTreeSet<&str> = tests
            .filter(|(test, _)| test.status == Status::Passed)
            .flat_map(|(_, places)| places)
            .filter_map(|place| place.path.as_deref())
            .collect();
        if shots.is_empty() {
            return;
        }
        *text += "\nScreenshots of the tests that passed:\n";
        for shot in shots.iter().take(PASSED_SHOTS) {
            *text += &format!("- {shot}\n");
        }
        if shots.len() > PASSED_SHOTS {
            *text += &format!("- …and {} more\n", shots.len() - PASSED_SHOTS);
        }
    }
}

/// `text` as the rest of a list's item.
fn indented(text: &str) -> String {
    text.trim_end().replace('\n', "\n  ")
}

/// Saves the screenshots a test attached without a file, which only the report has, beside those
/// Playwright saved in the folder `dir`, and adds where they are to the `tests` of
/// [`Locations`]. What has a file's name already is replaced, never written through: it can be a
/// link to a file outside the folder.
fn save_attached(report: &E2eReport, dir: &Path, tests: &mut [Vec<Place>]) {
    for file in &report.files {
        let extension = match file.content_type.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            _ => continue,
        };
        let is_it = |place: &Place| place.hash.as_ref() == Some(&file.sha256);
        let places: Vec<&Place> = tests.iter().flatten().filter(|p| is_it(p)).collect();
        if places.iter().all(|place| place.path.is_some()) {
            continue;
        }
        let saved = places.iter().find_map(|place| place.path.clone());
        let name: String = file
            .name
            .chars()
            .take(60)
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let name = format!("{name}-{}.{extension}", &file.sha256[..12]);
        let save = || -> Option<String> {
            let bytes = BASE64.decode(file.data.as_deref()?.as_bytes()).ok()?;
            let place = dir.join(RESULTS_DIR).join("attached");
            std::fs::create_dir_all(&place).ok()?;
            let place = place.canonicalize().ok()?;
            if !place.starts_with(dir.canonicalize().ok()?) {
                return None;
            }
            let place = place.join(&name);
            // Of a link, this removes the link alone. `create_new` opens nothing that is there.
            let _ = std::fs::remove_file(&place);
            let mut saved = std::fs::File::create_new(&place).ok()?;
            saved.write_all(&bytes).ok()?;
            Some(format!("{RESULTS_DIR}/attached/{name}"))
        };
        let Some(path) = saved.or_else(save) else {
            continue;
        };
        for place in tests.iter_mut().flatten().filter(|p| is_it(p)) {
            place.path.get_or_insert_with(|| path.clone());
        }
    }
}

/// What the check runs with: the JSON report to `file`, headless as on CI, no HTML report
/// opened.
fn environment(file: &Path) -> Vec<(String, String)> {
    let file = file.to_string_lossy().into_owned();
    vec![
        ("PLAYWRIGHT_JSON_OUTPUT_FILE".into(), file.clone()),
        ("PLAYWRIGHT_JSON_OUTPUT_NAME".into(), file),
        ("PLAYWRIGHT_HTML_OPEN".into(), "never".into()),
        ("CI".into(), "1".into()),
    ]
}

/// The report at `file`, if the check wrote one.
fn read_report(check: &str, file: &Path, dir: &Path) -> Result<Option<(E2eReport, Locations)>> {
    let Ok(meta) = std::fs::metadata(file) else {
        return Ok(None);
    };
    if meta.len() > MAX_REPORT {
        bail!("it is over {} MiB", MAX_REPORT >> 20);
    }
    let bytes = std::fs::read(file)?;
    parse_located(check, &bytes, dir).map(Some)
}

/// Reads Playwright's JSON report `json` of check `check`, which ran in `dir`: its tests,
/// screenshots, failure recordings and axe results. Attachments outside `dir` are skipped.
pub fn parse(check: &str, json: &[u8], dir: &Path) -> Result<E2eReport> {
    parse_located(check, json, dir).map(|(report, _)| report)
}

/// Where the files of a report's tests are, and how the tests it has no room for went. It isn't
/// in the signed report.
#[derive(Debug, Default)]
struct Locations {
    /// Those of each test, in the order of the report's tests.
    tests: Vec<Vec<Place>>,
    /// Attachments too large to keep that `tests` doesn't have.
    unlisted: u32,
    /// The tests after the first [`MAX_TESTS`], and how many of them failed.
    more: usize,
    more_failed: usize,
}

/// Where a test's screenshot, trace or video is, also of one too large for the report.
#[derive(Debug)]
struct Place {
    what: &'static str,
    /// Its hash, if the report keeps it.
    hash: Option<String>,
    /// Its path from the folder the check ran in, with `/`. None for one without a file.
    path: Option<String>,
}

/// [`parse`], with where its files are.
fn parse_located(check: &str, json: &[u8], dir: &Path) -> Result<(E2eReport, Locations)> {
    let report: Value =
        serde_json::from_slice(json).context("it isn't Playwright's JSON report")?;
    if !report.is_object() {
        bail!("it isn't Playwright's JSON report");
    }
    let mut parser = Parser {
        dir: dir.to_path_buf(),
        root: dir.canonicalize().ok(),
        left: MAX_FILES_TOTAL,
        locations: Locations::default(),
        report: E2eReport {
            check: check.to_owned(),
            ..Default::default()
        },
    };
    for suite in list(&report["suites"]) {
        parser.suite(suite, &[], true);
    }
    for error in list(&report["errors"]).iter().take(MAX_ERRORS) {
        if let Some(message) = error_text(error) {
            parser.report.errors.push(message);
        }
    }
    Ok((parser.report, parser.locations))
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// An error's message (or its value), without terminal colors, redacted and clipped.
fn error_text(error: &Value) -> Option<String> {
    let text = error["message"]
        .as_str()
        .or_else(|| error["value"].as_str())
        .or_else(|| error["stack"].as_str())?;
    let plain = regex::Regex::new("\x1b\\[[0-9;]*[A-Za-z]")
        .map(|ansi| ansi.replace_all(text, "").into_owned())
        .unwrap_or_else(|_| text.to_owned());
    let redacted = crate::redact::redact(&plain).0;
    let mut clipped: String = redacted.chars().take(MAX_ERROR).collect();
    if clipped.len() < redacted.len() {
        clipped.push('…');
    }
    Some(clipped)
}

fn result_is(result: &Value, statuses: &[&str]) -> bool {
    result["status"]
        .as_str()
        .is_some_and(|s| statuses.contains(&s))
}

/// How a test of Playwright's report went.
fn status_of(test: &Value) -> Status {
    let last = list(&test["results"]).last();
    match test["status"].as_str() {
        Some("expected")
            if test["expectedStatus"] == "skipped"
                || last.is_some_and(|r| result_is(r, &["skipped"])) =>
        {
            Status::Skipped
        }
        Some("expected") => Status::Passed,
        Some("skipped") => Status::Skipped,
        Some("flaky") => Status::Flaky,
        _ => Status::Failed,
    }
}

struct Parser {
    dir: PathBuf,
    root: Option<PathBuf>,
    left: u64,
    locations: Locations,
    report: E2eReport,
}

impl Parser {
    /// A suite: a file at the top, else a describe block whose title its tests' have.
    fn suite(&mut self, suite: &Value, titles: &[String], top: bool) {
        let mut titles = titles.to_vec();
        if !top && let Some(title) = suite["title"].as_str().filter(|t| !t.is_empty()) {
            titles.push(title.to_owned());
        }
        let file = suite["file"].as_str().unwrap_or_default();
        for spec in list(&suite["specs"]) {
            self.spec(spec, &titles, file);
        }
        for child in list(&suite["suites"]) {
            self.suite(child, &titles, false);
        }
    }

    fn spec(&mut self, spec: &Value, titles: &[String], file: &str) {
        let mut names = titles.to_vec();
        names.push(spec["title"].as_str().unwrap_or("(untitled)").to_owned());
        let title = names.join(" › ");
        let file = spec["file"].as_str().unwrap_or(file).to_owned();
        for test in list(&spec["tests"]) {
            if self.report.tests.len() >= MAX_TESTS {
                self.report.truncated = true;
                self.locations.more += 1;
                self.locations.more_failed += usize::from(status_of(test) == Status::Failed);
                continue;
            }
            let test = self.test(test, &title, &file);
            self.report.tests.push(test);
        }
    }

    fn test(&mut self, test: &Value, title: &str, file: &str) -> E2eTest {
        let results = list(&test["results"]);
        let last = results.last();
        let status = status_of(test);
        let failing = results
            .iter()
            .rev()
            .find(|r| !result_is(r, &["passed", "skipped"]));
        let error = failing.and_then(|r| {
            error_text(&r["error"]).or_else(|| list(&r["errors"]).first().and_then(error_text))
        });
        self.locations.tests.push(Vec::new());
        let mut entry = E2eTest {
            title: title.to_owned(),
            file: file.to_owned(),
            project: test["projectName"]
                .as_str()
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
            status,
            millis: last.and_then(|r| r["duration"].as_u64()).unwrap_or(0),
            error,
            screenshots: Vec::new(),
            trace: None,
            video: None,
        };
        if let Some(last) = last {
            for attachment in list(&last["attachments"]) {
                let name = attachment["name"].as_str().unwrap_or_default();
                let kind = attachment["contentType"].as_str().unwrap_or_default();
                if is_accessibility(name) {
                    self.violations(attachment, title);
                } else if kind.starts_with("image/") {
                    self.screenshot(attachment, &mut entry);
                }
            }
        }
        if matches!(status, Status::Failed | Status::Flaky)
            && let Some(failing) = failing
        {
            // A flaky test's last attempt passed: the failure's screenshots are in this one.
            let earlier = !last.is_some_and(|last| std::ptr::eq(last, failing));
            for attachment in list(&failing["attachments"]) {
                let name = attachment["name"].as_str().unwrap_or_default();
                let kind = attachment["contentType"].as_str().unwrap_or_default();
                let trace = name == "trace" || kind == "application/zip";
                let video = kind.starts_with("video/");
                if trace && entry.trace.is_none() {
                    entry.trace = self.attach("trace", attachment, MAX_RECORDING);
                } else if video && entry.video.is_none() {
                    entry.video = self.attach("video", attachment, MAX_RECORDING);
                } else if trace || video {
                    // The report keeps one of each: of another, only where it is.
                    let path = self.file(attachment).map(|(_, path)| path);
                    self.locate(if trace { "trace" } else { "video" }, None, path);
                } else if earlier && kind.starts_with("image/") {
                    self.screenshot(attachment, &mut entry);
                }
            }
        }
        entry
    }

    /// Keeps a screenshot of the test being read, `entry`, which has each once.
    fn screenshot(&mut self, attachment: &Value, entry: &mut E2eTest) {
        if let Some(hash) = self.attach("screenshot", attachment, MAX_SCREENSHOT)
            && !entry.screenshots.contains(&hash)
        {
            entry.screenshots.push(hash);
        }
    }

    /// The axe results a test attached: an array of violations, or axe's whole result.
    fn violations(&mut self, attachment: &Value, test: &str) {
        let file = self.file(attachment);
        let Some((bytes, _)) = self.read(attachment, file.as_ref(), MAX_SCREENSHOT, false) else {
            return;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        let found = if value.is_array() {
            list(&value)
        } else {
            list(&value["violations"])
        };
        for violation in found {
            if self.report.violations.len() >= MAX_VIOLATIONS {
                self.report.truncated = true;
                return;
            }
            let Some(id) = violation["id"].as_str() else {
                continue;
            };
            self.report.violations.push(Violation {
                test: test.to_owned(),
                id: id.to_owned(),
                impact: violation["impact"].as_str().map(str::to_owned),
                help: violation["help"]
                    .as_str()
                    .or_else(|| violation["description"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                nodes: list(&violation["nodes"]).len(),
            });
        }
    }

    /// Keeps an attachment of at most `max` bytes as a file of the report; its hash. Where its
    /// own file is goes to the places of the test being read, whatever its size.
    fn attach(&mut self, what: &'static str, attachment: &Value, max: u64) -> Option<String> {
        let file = self.file(attachment);
        let hash = self.keep(attachment, file.as_ref(), max);
        let path = file.map(|(_, path)| path);
        self.locate(what, hash.clone(), path);
        hash
    }

    /// Adds an attachment to the places of the test being read, once for each path, also of
    /// files with the same bytes. One without a file is the same as another with its bytes.
    fn locate(&mut self, what: &'static str, hash: Option<String>, path: Option<String>) {
        let Some(places) = self.locations.tests.last_mut() else {
            return;
        };
        let mut same = places.iter_mut().filter(|place| place.what == what);
        let listed = if path.is_some() {
            same.find(|p| p.path == path || p.path.is_none() && p.hash == hash)
        } else {
            same.find(|p| p.hash == hash)
        };
        match listed {
            Some(place) => place.path = place.path.take().or(path),
            None if hash.is_some() || path.is_some() => places.push(Place { what, hash, path }),
            None => {}
        }
    }

    fn keep(
        &mut self,
        attachment: &Value,
        file: Option<&(PathBuf, String)>,
        max: u64,
    ) -> Option<String> {
        let (bytes, name) = self.read(attachment, file, max, true)?;
        let sha256 = sha256_hex(&bytes);
        if self.report.file(&sha256).is_none() {
            self.left -= bytes.len() as u64;
            self.report.files.push(E2eFile {
                sha256: sha256.clone(),
                name,
                content_type: attachment["contentType"]
                    .as_str()
                    .unwrap_or("application/octet-stream")
                    .to_owned(),
                bytes: bytes.len() as u64,
                data: Some(BASE64.encode(&bytes)),
            });
        }
        Some(sha256)
    }

    /// The file of an attachment without a body, if it is inside the folder the check ran in, and
    /// its path from there ([`Place`]).
    fn file(&self, attachment: &Value) -> Option<(PathBuf, String)> {
        if attachment["body"].is_string() {
            return None;
        }
        let path = self.dir.join(attachment["path"].as_str()?);
        let path = path.canonicalize().ok()?;
        let within = path.strip_prefix(self.root.as_ref()?).ok()?;
        let parts: Vec<_> = within.iter().map(|part| part.to_string_lossy()).collect();
        let place = parts.join("/");
        path.is_file().then_some((path, place))
    }

    /// An attachment's bytes and file name: its body, or its `file` ([`Self::file`]). One over
    /// `max` (or, when `counted`, over what the report has left) is left out.
    fn read(
        &mut self,
        attachment: &Value,
        file: Option<&(PathBuf, String)>,
        max: u64,
        counted: bool,
    ) -> Option<(Vec<u8>, String)> {
        let label = attachment["name"].as_str().unwrap_or("attachment");
        let limit = if counted { max.min(self.left) } else { max };
        let listed = counted && file.is_some();
        let (bytes, name) = if let Some(body) = attachment["body"].as_str() {
            let bytes = BASE64.decode(body.as_bytes()).ok()?;
            (bytes, label.to_owned())
        } else {
            let (path, _) = file?;
            if std::fs::metadata(path).ok()?.len() > limit {
                self.omit(listed);
                return None;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| label.to_owned());
            (std::fs::read(path).ok()?, name)
        };
        if bytes.len() as u64 > limit {
            self.omit(listed);
            return None;
        }
        Some((bytes, name))
    }

    /// Counts an attachment left out for its size, which the places of its test have if `listed`.
    fn omit(&mut self, listed: bool) {
        self.report.omitted += 1;
        self.locations.unlisted += u32::from(!listed);
    }
}

fn is_accessibility(name: &str) -> bool {
    [ACCESSIBILITY, "axe", "axe-results"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

/// Saves the files of `report` that came with their bytes in `run_dir`, by hash, and leaves
/// their bytes out of it. Bytes that don't match their signed hash aren't kept.
pub fn save_files(report: &mut E2eReport, run_dir: &Path) -> Result<()> {
    for file in &mut report.files {
        let Some(data) = file.data.take() else {
            continue;
        };
        let Ok(bytes) = BASE64.decode(data.as_bytes()) else {
            continue;
        };
        if !is_hash(&file.sha256) || sha256_hex(&bytes) != file.sha256 {
            continue;
        }
        let dir = run_dir.join(FILES_DIR);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::write(dir.join(&file.sha256), bytes)?;
    }
    Ok(())
}

/// A file of an e2e report saved with the run in `run_dir`, if it is there and still matches
/// its hash.
pub fn saved_file(run_dir: &Path, sha256: &str) -> Option<Vec<u8>> {
    if !is_hash(sha256) {
        return None;
    }
    let bytes = std::fs::read(run_dir.join(FILES_DIR).join(sha256)).ok()?;
    (sha256_hex(&bytes) == sha256).then_some(bytes)
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/e2e")
    }

    fn fixture_report() -> E2eReport {
        let dir = fixture();
        let json = std::fs::read(dir.join("report.json")).unwrap();
        parse(CHECK, &json, &dir).unwrap()
    }

    #[test]
    fn a_playwright_report_gives_each_tests_result_screenshots_and_failure_recordings() {
        let report = fixture_report();
        assert_eq!(report.tests.len(), 5, "{report:#?}");
        let sorted = report.sorted();
        // Failures first, then flaky, passed and skipped.
        assert_eq!(sorted[0].status, Status::Failed);
        assert_eq!(sorted[0].title, "sign in › rejects a wrong password");
        assert_eq!(sorted[0].project.as_deref(), Some("chromium-dark"));
        let error = sorted[0].error.as_deref().unwrap();
        assert!(error.contains("toBeVisible"), "{error}");
        assert!(
            !error.contains('\x1b'),
            "terminal colors are removed: {error:?}"
        );
        assert_eq!(sorted[1].status, Status::Flaky);
        assert_eq!(sorted.last().unwrap().status, Status::Skipped);
        // The failure's screenshot, trace and video are kept, with their bytes.
        let failed = sorted[0];
        assert_eq!(failed.screenshots.len(), 1);
        let trace = report.file(failed.trace.as_deref().unwrap()).unwrap();
        assert_eq!(trace.content_type, "application/zip");
        assert!(report.file(failed.video.as_deref().unwrap()).is_some());
        let shot = report.file(&failed.screenshots[0]).unwrap();
        assert_eq!(shot.content_type, "image/png");
        let bytes = BASE64
            .decode(shot.data.as_deref().unwrap().as_bytes())
            .unwrap();
        assert_eq!(sha256_hex(&bytes), shot.sha256);
        // A passing test keeps its screenshot, never a trace.
        let passed = sorted.iter().find(|t| t.status == Status::Passed).unwrap();
        assert_eq!(passed.screenshots.len(), 1);
        assert!(passed.trace.is_none() && passed.video.is_none());
        // axe's violations, by test.
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].id, "color-contrast");
        assert_eq!(report.violations[0].nodes, 2);
        assert_eq!(
            report.tally(),
            "2 passed, 1 failed, 1 flaky, 1 skipped; 1 accessibility violation"
        );
        // An attachment outside the folder the check ran in isn't read.
        assert_eq!(report.omitted, 0);
        assert!(
            report.files.iter().all(|f| f.name != "outside.png"),
            "{:?}",
            report.files
        );
    }

    #[test]
    fn the_locked_playwright_version_is_read_or_what_is_wrong_with_the_lockfile_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let said = || locked_playwright(dir.path()).map_err(|e| format!("{e:#}"));
        assert_eq!(said().unwrap_err(), format!("{LOCKFILE} is missing"));

        std::fs::create_dir(dir.path().join("e2e")).unwrap();
        let locked = |text: &str| {
            std::fs::write(dir.path().join(LOCKFILE), text).unwrap();
            said()
        };
        let v3 = |version: &str| {
            format!(
                r#"{{"packages": {{"": {{"devDependencies": {{"@playwright/test": "^1.55.0"}}}},
                    "node_modules/@playwright/test": {{"version": "{version}"}}}}}}"#
            )
        };
        assert_eq!(locked(&v3("1.58.2")).unwrap(), "1.58.2");
        assert_eq!(locked(&v3("1.59.0-alpha.1")).unwrap(), "1.59.0-alpha.1");
        let v1 = r#"{"dependencies": {"@playwright/test": {"version": "1.56.1"}}}"#;
        assert_eq!(locked(v1).unwrap(), "1.56.1");

        for version in ["^1.55.0", "1.55", "1.55.0-", "latest", "1.55.0\\u001b[2J"] {
            let wrong = locked(&v3(version)).unwrap_err();
            assert!(wrong.contains("gives no exact version"), "{wrong}");
        }
        let wrong = locked("{").unwrap_err();
        assert!(wrong.contains("isn't valid JSON"), "{wrong}");
        for text in ["[]", r#"{"packages": {"": {}}}"#] {
            let wrong = locked(text).unwrap_err();
            assert!(wrong.contains("doesn't lock @playwright/test"), "{wrong}");
        }
    }

    /// Issue #5195: a link that has the name of an attached screenshot's file is replaced: the
    /// file it leads to, outside the workspace, stays as it was. A hard link shows it where a
    /// user may make no symbolic one, as on Windows.
    #[test]
    fn an_attached_screenshot_is_never_written_through_a_link_to_a_file_outside_the_workspace() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;

        let bytes = b"a screenshot";
        let hash = sha256_hex(bytes);
        let report = E2eReport {
            files: vec![E2eFile {
                sha256: hash.clone(),
                name: "page".into(),
                content_type: "image/png".into(),
                bytes: bytes.len() as u64,
                data: Some(BASE64.encode(bytes)),
            }],
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let outside = dir.path().join("outside.txt");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(&outside, "the owner's").unwrap();
        let save = || {
            let mut tests = [vec![Place {
                what: "screenshot",
                hash: Some(hash.clone()),
                path: None,
            }]];
            save_attached(&report, &workspace, &mut tests);
            let place = workspace.join(tests[0][0].path.as_ref().expect("it was saved"));
            assert_eq!(std::fs::read(&place).unwrap(), bytes);
            assert_eq!(std::fs::read(&outside).unwrap(), b"the owner's");
            place
        };
        let place = save();
        assert_eq!(save(), place, "saved again, over its own file");

        std::fs::remove_file(&place).unwrap();
        std::fs::hard_link(&outside, &place).unwrap();
        save();

        std::fs::remove_file(&place).unwrap();
        match symlink(&outside, &place) {
            Ok(()) => {
                save();
                assert!(std::fs::symlink_metadata(&place).unwrap().is_file());
            }
            Err(_) if cfg!(windows) => {}
            Err(e) => panic!("{e}"),
        }
    }

    /// Issue #5195: the answer on a spec gives the path of a screenshot or a trace that is too
    /// large for the report, by itself or with those before it. The report has none of it.
    #[test]
    fn a_specs_answer_gives_the_paths_of_attachments_too_large_for_the_report() {
        let dir = tempfile::tempdir().unwrap();
        let attached = |name: &str, kind: &str, first: u8, bytes: u64| {
            let path = dir.path().join(name);
            std::fs::write(&path, [first]).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_len(bytes).unwrap();
            serde_json::json!({ "name": "it", "contentType": kind, "path": path })
        };
        let test = |title: &str, attachments: Vec<Value>| {
            serde_json::json!({ "title": title, "tests": [{
                "status": "unexpected",
                "results": [{ "status": "failed", "attachments": attachments }],
            }] })
        };
        let zip = "application/zip";
        let shot = attached("shot.png", "image/png", 0, MAX_SCREENSHOT + 1);
        let specs = [
            test("one", vec![shot, attached("1.zip", zip, 1, MAX_RECORDING)]),
            test("two", vec![attached("2.zip", zip, 2, MAX_RECORDING)]),
            test("three", vec![attached("3.zip", zip, 3, 1)]),
        ];
        let json = serde_json::json!({ "suites": [{ "file": "a.spec.mjs", "specs": specs }] });
        let json = json.to_string();
        let (report, locations) = parse_located(CHECK, json.as_bytes(), dir.path()).unwrap();
        let kept: Vec<&str> = report.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(kept, ["1.zip", "2.zip"]);
        assert_eq!(report.omitted, 2);
        assert!(report.tests[0].screenshots.is_empty());
        assert!(report.tests[2].trace.is_none());

        let run = SpecRun {
            result: serde_json::from_value(serde_json::json!({
                "name": CHECK, "command": "", "exit_code": 1, "passed": false, "millis": 0,
                "output": "",
            }))
            .unwrap(),
            waited: None,
            report: Some(report),
            locations,
        };
        let answer = run.answer();
        for said in [
            "- failed: one, in a.spec.mjs\n  screenshot: shot.png\n  trace: 1.zip\n",
            "- failed: two, in a.spec.mjs\n  trace: 2.zip\n",
            "- failed: three, in a.spec.mjs\n  trace: 3.zip\n",
        ] {
            assert!(answer.contains(said), "{said:?} in {answer}");
        }
        assert!(!answer.contains("too large"), "{answer}");
    }

    /// Issue #5195: the answer on a spec gives the path of each recording and screenshot of a
    /// failed test, also of a second video or trace, which the report doesn't keep, and of
    /// screenshots with the same bytes, which it keeps once.
    #[test]
    fn a_specs_answer_gives_the_path_of_every_attachment_of_a_failed_test() {
        let dir = tempfile::tempdir().unwrap();
        let attached = |name: &str, kind: &str, bytes: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            serde_json::json!({ "name": "it", "contentType": kind, "path": path })
        };
        let body = serde_json::json!({
            "name": "it", "contentType": "image/png", "body": BASE64.encode(b"the page"),
        });
        let attachments = vec![
            body,
            attached("1.png", "image/png", "the page"),
            attached("2.png", "image/png", "the page"),
            attached("1.webm", "video/webm", "a page"),
            attached("2.webm", "video/webm", "a popup"),
            attached("1.zip", "application/zip", "a context"),
            attached("2.zip", "application/zip", "another"),
        ];
        let json = serde_json::json!({ "suites": [{ "file": "a.spec.mjs", "specs": [{
            "title": "one", "tests": [{
                "status": "unexpected",
                "results": [{ "status": "failed", "attachments": attachments }],
            }],
        }] }] });
        let json = json.to_string();
        let (report, locations) = parse_located(CHECK, json.as_bytes(), dir.path()).unwrap();
        let kept: Vec<&str> = report.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(kept, ["it", "1.webm", "1.zip"]);
        assert_eq!(report.tests[0].screenshots.len(), 1);
        assert_eq!(report.omitted, 0);

        let run = SpecRun {
            result: serde_json::from_value(serde_json::json!({
                "name": CHECK, "command": "", "exit_code": 1, "passed": false, "millis": 0,
                "output": "",
            }))
            .unwrap(),
            waited: None,
            report: Some(report),
            locations,
        };
        let answer = run.answer();
        let said = "- failed: one, in a.spec.mjs\n  screenshot: 1.png\n  screenshot: 2.png\n  \
                    video: 1.webm\n  video: 2.webm\n  trace: 1.zip\n  trace: 2.zip\n";
        assert!(answer.contains(said), "{said:?} in {answer}");
    }

    fn ended_well() -> CheckResult {
        serde_json::from_value(serde_json::json!({
            "name": CHECK, "command": "", "exit_code": 0, "passed": true, "millis": 0,
            "output": "the command's output",
        }))
        .unwrap()
    }

    /// Issue #5195: the answer on a spec gives the screenshots of a flaky test's failed attempt
    /// with those of the retry that passed, each once.
    #[test]
    fn a_specs_answer_gives_the_screenshots_of_a_flaky_tests_failed_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let attached = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            serde_json::json!({ "name": "it", "contentType": "image/png", "path": path })
        };
        let json = serde_json::json!({ "suites": [{ "file": "a.spec.mjs", "specs": [{
            "title": "one", "tests": [{
                "status": "flaky",
                "results": [
                    { "status": "failed", "error": { "message": "no alert" },
                      "attachments": [attached("failed.png"), attached("both.png")] },
                    { "status": "passed",
                      "attachments": [attached("both.png"), attached("passed.png")] },
                ],
            }],
        }] }] });
        let found = parse_located(CHECK, json.to_string().as_bytes(), dir.path()).unwrap();
        assert_eq!(found.0.tests[0].screenshots.len(), 3);

        let answer = SpecRun::new(ended_well(), None, Some(found)).answer();
        let said = "- flaky, it passed on a retry: one, in a.spec.mjs\n  no alert\n  \
                    screenshot: both.png\n  screenshot: passed.png\n  screenshot: failed.png\n";
        assert!(answer.contains(said), "{said:?} in {answer}");
    }

    /// Issue #5195: a spec whose command ends well doesn't pass when a test after those the
    /// report keeps failed, and its answer says so. More tests that passed change nothing.
    #[test]
    fn a_spec_with_a_failed_test_after_those_the_report_keeps_didnt_pass() {
        let run = |last: &str| {
            let mut statuses = vec!["expected"; MAX_TESTS + 1];
            statuses.push(last);
            let tests: Vec<Value> = statuses
                .iter()
                .map(|status| serde_json::json!({ "status": status }))
                .collect();
            let json = serde_json::json!({ "suites": [{
                "file": "a.spec.mjs", "specs": [{ "title": "one", "tests": tests }],
            }] });
            let json = json.to_string();
            let found = parse_located(CHECK, json.as_bytes(), Path::new(".")).unwrap();
            assert_eq!(found.0.tests.len(), MAX_TESTS);
            assert!(found.0.truncated);
            SpecRun::new(ended_well(), None, Some(found))
        };
        let passed = run("expected");
        assert!(passed.result.passed);
        let answer = passed.answer();
        assert!(answer.starts_with("Tests passed: 1000 passed."), "{answer}");
        assert!(
            answer.contains("Of the 2 after them, 0 failed."),
            "{answer}"
        );

        let failed = run("unexpected");
        assert!(!failed.result.passed);
        let answer = failed.answer();
        assert!(answer.starts_with("Tests failed: 1000 passed."), "{answer}");
        assert!(
            answer.contains("Of the 2 after them, 1 failed."),
            "{answer}"
        );
        assert!(answer.ends_with("the command's output"), "{answer}");
    }

    #[test]
    fn saved_e2e_files_are_kept_apart_by_hash_and_only_if_they_match() {
        let mut report = fixture_report();
        let dir = tempfile::tempdir().unwrap();
        let hash = report.files[0].sha256.clone();
        // Bytes that don't match their hash are dropped.
        report.files[1].data = Some(BASE64.encode(b"not the file"));
        let other = report.files[1].sha256.clone();
        save_files(&mut report, dir.path()).unwrap();
        assert!(report.files.iter().all(|f| f.data.is_none()));
        assert!(saved_file(dir.path(), &hash).is_some());
        assert!(saved_file(dir.path(), &other).is_none());
        assert!(saved_file(dir.path(), "../run.json").is_none());
    }
}
