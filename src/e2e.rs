//! End-to-end UX tests (#1038). A folder's `e2e` check runs its Playwright tests headless,
//! and the worker keeps what they found in its signed evidence: each test's result, its
//! screenshots, a trace or video of each failure, and the accessibility violations axe
//! reported. The built-in `e2e` skill and `e2e.plan` playbook have a model write such tests.
//!
//! The check writes Playwright's JSON report to a file of the worker's, outside the folder
//! (`PLAYWRIGHT_JSON_OUTPUT_FILE`), which [`parse`] reads. Attachments are read only from
//! inside the folder the check ran in. A file's hash is in the signed record; its bytes travel
//! with it unsigned and are saved apart with the run (see [`save_files`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    let mut options = CheckOptions {
        live,
        ..Default::default()
    };
    let scratch = (name == CHECK).then(|| {
        std::env::temp_dir().join(format!("proofkin-e2e-{}", uuid::Uuid::new_v4().simple()))
    });
    let report_file = scratch.as_ref().and_then(|scratch| {
        std::fs::create_dir_all(scratch).ok()?;
        Some(scratch.join("report.json"))
    });
    if let Some(file) = &report_file {
        options.env = environment(file);
    }
    let mut result =
        crate::evidence::run_check_live(name, command, dir, timeout, &options, progress).await;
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
    if let Some(scratch) = scratch {
        let _ = std::fs::remove_dir_all(scratch);
    }
    (result, report)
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
fn read_report(check: &str, file: &Path, dir: &Path) -> Result<Option<E2eReport>> {
    let Ok(meta) = std::fs::metadata(file) else {
        return Ok(None);
    };
    if meta.len() > MAX_REPORT {
        bail!("it is over {} MiB", MAX_REPORT >> 20);
    }
    let bytes = std::fs::read(file)?;
    parse(check, &bytes, dir).map(Some)
}

/// Reads Playwright's JSON report `json` of check `check`, which ran in `dir`: its tests,
/// screenshots, failure recordings and axe results. Attachments outside `dir` are skipped.
pub fn parse(check: &str, json: &[u8], dir: &Path) -> Result<E2eReport> {
    let report: Value =
        serde_json::from_slice(json).context("it isn't Playwright's JSON report")?;
    if !report.is_object() {
        bail!("it isn't Playwright's JSON report");
    }
    let mut parser = Parser {
        dir: dir.to_path_buf(),
        root: dir.canonicalize().ok(),
        left: MAX_FILES_TOTAL,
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
    Ok(parser.report)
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

struct Parser {
    dir: PathBuf,
    root: Option<PathBuf>,
    left: u64,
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
                return;
            }
            let test = self.test(test, &title, &file);
            self.report.tests.push(test);
        }
    }

    fn test(&mut self, test: &Value, title: &str, file: &str) -> E2eTest {
        let results = list(&test["results"]);
        let last = results.last();
        let result_is = |r: &Value, statuses: &[&str]| {
            r["status"].as_str().is_some_and(|s| statuses.contains(&s))
        };
        let status = match test["status"].as_str() {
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
        };
        let failing = results
            .iter()
            .rev()
            .find(|r| !result_is(r, &["passed", "skipped"]));
        let error = failing.and_then(|r| {
            error_text(&r["error"]).or_else(|| list(&r["errors"]).first().and_then(error_text))
        });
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
                } else if kind.starts_with("image/")
                    && let Some(hash) = self.attach(attachment, MAX_SCREENSHOT)
                    && !entry.screenshots.contains(&hash)
                {
                    entry.screenshots.push(hash);
                }
            }
        }
        if matches!(status, Status::Failed | Status::Flaky)
            && let Some(failing) = failing
        {
            for attachment in list(&failing["attachments"]) {
                let name = attachment["name"].as_str().unwrap_or_default();
                let kind = attachment["contentType"].as_str().unwrap_or_default();
                if entry.trace.is_none() && (name == "trace" || kind == "application/zip") {
                    entry.trace = self.attach(attachment, MAX_RECORDING);
                } else if entry.video.is_none() && kind.starts_with("video/") {
                    entry.video = self.attach(attachment, MAX_RECORDING);
                }
            }
        }
        entry
    }

    /// The axe results a test attached: an array of violations, or axe's whole result.
    fn violations(&mut self, attachment: &Value, test: &str) {
        let Some((bytes, _)) = self.read(attachment, MAX_SCREENSHOT, false) else {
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

    /// Keeps an attachment of at most `max` bytes as a file of the report; its hash.
    fn attach(&mut self, attachment: &Value, max: u64) -> Option<String> {
        let (bytes, name) = self.read(attachment, max, true)?;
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

    /// An attachment's bytes and file name: its body, or its file if that is inside the
    /// folder the check ran in. One over `max` (or, when `counted`, over what the report has
    /// left) is left out.
    fn read(&mut self, attachment: &Value, max: u64, counted: bool) -> Option<(Vec<u8>, String)> {
        let label = attachment["name"].as_str().unwrap_or("attachment");
        let limit = if counted { max.min(self.left) } else { max };
        let (bytes, name) = if let Some(body) = attachment["body"].as_str() {
            let bytes = BASE64.decode(body.as_bytes()).ok()?;
            (bytes, label.to_owned())
        } else {
            let path = Path::new(attachment["path"].as_str()?);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                self.dir.join(path)
            };
            let path = path.canonicalize().ok()?;
            if !self
                .root
                .as_ref()
                .is_some_and(|root| path.starts_with(root))
            {
                return None;
            }
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() {
                return None;
            }
            if meta.len() > limit {
                self.report.omitted += 1;
                return None;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| label.to_owned());
            (std::fs::read(&path).ok()?, name)
        };
        if bytes.len() as u64 > limit {
            self.report.omitted += 1;
            return None;
        }
        Some((bytes, name))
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
