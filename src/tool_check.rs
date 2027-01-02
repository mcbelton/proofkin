//! Whether a model's shell has the tools it needs ([`TOOLS`], #4895), checked where it needs
//! them: each tool says its version in a session of the Copilot CLI with a step's sandbox and
//! `PATH` ([`StepShell`]). A tool that runs beside the sandbox may not start in it, so only an
//! answer the CLI says came from the sandbox makes a tool OK. `proofkin doctor` prints what is
//! found ([`doctor_lines`]), and a worker tells its boss ([`ToolCheck`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use futures_util::future::BoxFuture;

use crate::llm::copilot::UPDATE_CLI;
use crate::llm::copilot::step_shell::{Answer, NoSandbox, RUN_LIMIT, StepShell};
use crate::llm::policy::tools::{
    Asked, FoundTool, NeededFor, PYTHON, RUST, Search, TOOLS, Tool, Version, version_in,
};
use crate::protocol::ToolReport;
use crate::work_drive::MissingDrive;

/// What finds out about the tools, for a worker's report.
pub trait ToolCheck: Send + Sync {
    fn check(&self) -> BoxFuture<'_, Vec<ToolReport>>;
}

/// The real check, in the sandbox of a step's shell.
#[derive(Default)]
pub struct InSandbox {
    /// Why no shell started at the last check, said once: it is made again while that lasts.
    said: Mutex<Option<String>>,
}

impl ToolCheck for InSandbox {
    fn check(&self) -> BoxFuture<'_, Vec<ToolReport>> {
        Box::pin(async {
            let (reports, no_shell) = check().await;
            let why = no_shell.map(|error| format!("{error:#}"));
            let mut said = self.said.lock().unwrap();
            if *said != why {
                if let Some(why) = &why {
                    eprintln!("could not check the tools a model's shell needs: {why}");
                }
                *said = why;
            }
            reports
        })
    }
}

/// Why a tool is MISS.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Why {
    /// The host has no sandbox, so nothing is known of the tool, and its models get no shell.
    NoSandbox,
    /// No shell started, for another reason: the Copilot CLI is missing or failed, say.
    NoShell,
    /// Its command didn't run, or ran beside the sandbox.
    NotSandboxed,
    Hung,
    TooOld {
        version: String,
        oldest: Version,
    },
    Preview {
        version: String,
    },
    NotFound,
    /// The machine has it, but the sandbox can't read or start it.
    CantStart,
    NoVersion(Option<i64>),
    /// It said its version, but its command ended with this code.
    Failed(i64),
    /// It said its version, but the CLI didn't say how its command ended.
    NoEnd,
    /// It starts, but a command of this name doesn't run it.
    NotBy(&'static str),
}

impl Why {
    /// Why no shell started, by the `error`.
    fn no_shell(error: &anyhow::Error) -> Self {
        if error.is::<NoSandbox>() {
            Why::NoSandbox
        } else {
            Why::NoShell
        }
    }

    /// In words, without what the tool printed: that may name the machine's folders, and the
    /// boss gets this.
    fn text(&self) -> String {
        match self {
            Why::NoSandbox => "the sandbox of a model's shell doesn't start".to_owned(),
            Why::NoShell => "a model's shell didn't start".to_owned(),
            Why::NotSandboxed => "its command didn't run in the sandbox".to_owned(),
            Why::Hung => {
                let limit = RUN_LIMIT.as_secs();
                format!("it didn't answer in {limit} seconds and was stopped")
            }
            Why::TooOld { version, oldest } => {
                let [major, minor, patch] = oldest;
                format!("{version} is too old: it needs {major}.{minor}.{patch} or later")
            }
            Why::Preview { version } => format!("{version} is a preview: it needs a release"),
            Why::NotFound => "not found".to_owned(),
            Why::CantStart => "it can't be started in the sandbox".to_owned(),
            Why::NoVersion(Some(code)) => format!("it said no version (exit code {code})"),
            Why::NoVersion(None) => "it said no version".to_owned(),
            Why::Failed(code) => format!("it said its version but failed (exit code {code})"),
            Why::NoEnd => "it said its version, but not whether its command succeeded".to_owned(),
            Why::NotBy(name) => format!("it starts in the sandbox, but `{name}` doesn't run it"),
        }
    }

    /// Whether the sandbox gave no answer of the tool, which may start there all the same.
    fn no_answer(&self) -> bool {
        matches!(
            self,
            Why::NoSandbox | Why::NoShell | Why::NotSandboxed | Why::Hung | Why::NoEnd
        )
    }

    /// The one command or sentence that helps `tool`.
    fn help(&self, tool: &Tool) -> &'static str {
        match self {
            Why::NoSandbox | Why::NotSandboxed if cfg!(target_os = "linux") => {
                "install Bubblewrap (bwrap), e.g. sudo apt install bubblewrap"
            }
            Why::NoSandbox | Why::NotSandboxed | Why::NoEnd => UPDATE_CLI,
            Why::NoShell => "run `proofkin doctor` on it: it says why",
            Why::NotBy("python3") => {
                "let Proofkin write in `tools\\python3` beside its program or in \
                 `%LOCALAPPDATA%\\proofkin\\tools\\python3`, and have your security program allow \
                 the `python3` there"
            }
            Why::NotBy(_) => {
                "remove any other `python` from the folders of PowerShell 7 and Node.js, which come \
                 first on the shell's `PATH`, or install Python for all users again"
            }
            _ => tool.help,
        }
    }
}

/// The version of `tool` by its `answer`, or why it is MISS. `on_machine`: whether one that
/// will do was found outside the sandbox.
fn judge(tool: &Tool, answer: &Answer, on_machine: bool) -> Result<String, Why> {
    if answer.hung {
        return Err(Why::Hung);
    }
    if !answer.sandboxed {
        return Err(Why::NotSandboxed);
    }
    let said = answer.said.lines().find_map(|line| {
        let version = line.trim().strip_prefix(tool.before_version)?;
        let word = version.split_whitespace().next()?;
        Some((word.to_owned(), version_in(word)?))
    });
    let failed = answer.code.filter(|code| *code != 0 && !tool.version_fails);
    if let (Some((version, numbers)), None) = (&said, failed) {
        let version = version.clone();
        return match tool.oldest {
            Some(oldest) if !tool.will_do(*numbers) => Err(Why::TooOld { version, oldest }),
            _ if tool.is_preview(&version) => Err(Why::Preview { version }),
            _ if answer.code.is_none() => Err(Why::NoEnd),
            _ => Ok(version),
        };
    }
    let text = answer.said.to_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
    if answer.code == Some(126) || says(&["failed to run", "access is denied", "permission denied"])
    {
        return Err(Why::CantStart);
    }
    if answer.code == Some(127) || says(&["is not recognized as", "command not found"]) {
        return Err(if on_machine {
            Why::CantStart
        } else {
            Why::NotFound
        });
    }
    Err(match failed {
        Some(code) if said.is_some() => Why::Failed(code),
        _ => Why::NoVersion(answer.code),
    })
}

/// What was found of a tool outside the sandbox. It never makes the tool OK.
#[derive(Debug, Clone, Copy, Default)]
struct Outside {
    found: bool,
    /// The disk space of Proofkin's copy, in bytes, if that is the one used.
    brought: Option<u64>,
}

impl Outside {
    fn of(found: &FoundTool) -> Self {
        let size = || crate::resources::folder_size(&found.folder);
        Self {
            found: true,
            brought: found.brought.then(size),
        }
    }
}

/// What the machine has of the tools, by name.
fn outside() -> HashMap<&'static str, Outside> {
    let search = Search::here();
    let found = TOOLS
        .iter()
        .filter_map(|tool| Some((tool.name, Outside::of(&tool.search(&search)?))));
    found.collect()
}

/// The tools this machine's shells need.
fn needed() -> impl Iterator<Item = &'static Tool> {
    TOOLS
        .into_iter()
        .filter(|tool| cfg!(windows) || !tool.windows_only)
}

fn report(tool: &Tool, judged: Result<String, Why>, outside: Outside) -> ToolReport {
    let (version, why) = match judged {
        Ok(version) => (Some(version), None),
        Err(why) => (None, Some(why)),
    };
    // Its models get no shell then, so their work needs no tool for one.
    let no_sandbox = why == Some(Why::NoSandbox);
    let no_answer = why.as_ref().is_some_and(Why::no_answer);
    ToolReport {
        name: tool.name.to_owned(),
        ok: why.is_none(),
        version,
        brought: outside.brought.is_some(),
        size: outside.brought,
        unchecked: no_sandbox || outside.found && no_answer,
        no_sandbox,
        no_answer,
        help: why.as_ref().map(|why| why.help(tool).to_owned()),
        why: why.map(|why| why.text()),
        ..ToolReport::default()
    }
}

/// Asks each of `tools` for its version with `run`, all at once.
async fn ask<F: Future<Output = Answer>>(
    tools: impl Iterator<Item = &'static Tool>,
    outside: &HashMap<&'static str, Outside>,
    run: impl Fn(&'static str) -> F,
) -> Vec<ToolReport> {
    let asked = tools.map(|tool| {
        let answer = run(tool.version_command);
        async move {
            let outside = outside.get(tool.name).copied().unwrap_or_default();
            report(tool, judge(tool, &answer.await, outside.found), outside)
        }
    });
    futures_util::future::join_all(asked).await
}

/// How the very Python a shell was granted did in its sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Started,
    /// It started, but the shell's `python` or `python3` isn't known to run it.
    NotByName,
    NotStarted,
    /// It gave no answer, while another tool did.
    Hung,
    /// Nothing says.
    Unknown,
}

/// What a check found.
struct Checked {
    /// A line for each tool.
    reports: Vec<ToolReport>,
    /// Why no shell started, if none did: each tool is MISS then.
    no_shell: Option<anyhow::Error>,
    /// The Python the shell was granted, as it was when asked, and how that one did.
    python: Option<(Asked, Seen)>,
}

/// Checks the tools in the sandbox of a step's shell. With why no shell started, if none did.
async fn check() -> (Vec<ToolReport>, Option<anyhow::Error>) {
    settled(check_once, next_python).await
}

/// The Python to check next. The search may wait for programs to say their version.
async fn next_python() -> Option<FoundTool> {
    let search = || PYTHON.search(&Search::here());
    tokio::task::spawn_blocking(search).await.ok().flatten()
}

/// What `check` finds: again each time a Python of the machine doesn't start in the sandbox, or
/// hangs there twice, and another, which `next` finds then, takes its place, Proofkin's copy
/// last.
async fn settled<F: Future<Output = Checked>, N: Future<Output = Option<FoundTool>>>(
    check: impl Fn() -> F,
    next: impl Fn() -> N,
) -> (Vec<ToolReport>, Option<anyhow::Error>) {
    let mut hung = None;
    loop {
        let checked = check().await;
        let again = match checked.python {
            Some((asked, seen)) => note_python(asked, seen, &mut hung, &next).await,
            None => false,
        };
        if !again {
            return (checked.reports, checked.no_shell);
        }
    }
}

/// Keeps how the Python `asked` did in the sandbox: one of the machine that didn't start is no
/// longer used ([`Tool::note_start`]), and one that hung in this check and the last, as `hung`
/// says, comes after the others for a while ([`Tool::note_hung`]). Of one whose program was
/// replaced meanwhile, nothing is kept. Returns whether there is one to check then.
async fn note_python<N: Future<Output = Option<FoundTool>>>(
    asked: Asked,
    seen: Seen,
    hung: &mut Option<FoundTool>,
    next: impl Fn() -> N,
) -> bool {
    match seen {
        Seen::Unknown => false,
        _ if PYTHON.replaced(&asked) => true,
        Seen::Started => {
            PYTHON.note_start(&asked, true);
            false
        }
        // It doesn't take the place of one that is known to work.
        Seen::NotByName => false,
        Seen::NotStarted => {
            PYTHON.note_start(&asked, false);
            !asked.found.brought && next().await.is_some()
        }
        Seen::Hung if hung.as_ref() != Some(&asked.found) => {
            *hung = Some(asked.found);
            true
        }
        Seen::Hung => {
            PYTHON.note_hung(&asked);
            let next = next().await;
            next.is_some_and(|next| next != asked.found && !PYTHON.hung(&next))
        }
    }
}

async fn check_once() -> Checked {
    let outside = tokio::task::spawn_blocking(outside);
    let shell = StepShell::open().await;
    let outside = outside.await.unwrap_or_default();
    match shell {
        Ok(shell) => {
            let shell_ref = &shell;
            let run = |command: String| async move { shell_ref.run(&command).await };
            let python = shell.python().cloned();
            let checked = check_in(needed().collect(), outside, python, run).await;
            shell.close().await;
            checked
        }
        Err(error) => {
            let reports = needed().map(|tool| {
                let outside = outside.get(tool.name).copied().unwrap_or_default();
                report(tool, Err(Why::no_shell(&error)), outside)
            });
            Checked {
                reports: reports.collect(),
                no_shell: Some(error),
                python: None,
            }
        }
    }
}

/// Checks `tools` in a shell that runs commands with `run` and was granted `python`. That one may
/// differ from the one in `outside`, as when an install ended in between.
async fn check_in<F: Future<Output = Answer>>(
    tools: Vec<&'static Tool>,
    mut outside: HashMap<&'static str, Outside>,
    python: Option<FoundTool>,
    run: impl Fn(String) -> F,
) -> Checked {
    if let Some(found) = python.clone() {
        let own = tokio::task::spawn_blocking(move || Outside::of(&found)).await;
        outside.insert(PYTHON.name, own.unwrap_or_default());
    }
    let at = tools.iter().position(|tool| tool.name == PYTHON.name);
    let others = tools.iter().filter(|tool| tool.name != PYTHON.name);
    let others = ask(others.copied(), &outside, |command| run(command.to_owned()));
    let Some(at) = at else {
        return Checked {
            reports: others.await,
            no_shell: None,
            python: None,
        };
    };
    let own = outside.get(PYTHON.name).copied().unwrap_or_default();
    // Before it runs: an installer may replace it meanwhile.
    let as_asked = python.as_ref().map(|found| PYTHON.asked(found));
    let asked = ask_python(python.as_ref(), own.found, &run);
    let (mut reports, (judged, seen)) = futures_util::future::join(others, asked).await;
    let seen = match seen {
        Seen::Hung if reports.iter().all(|tool| tool.no_answer) => Seen::Unknown,
        seen => seen,
    };
    reports.insert(at, report(&PYTHON, judged, own));
    Checked {
        reports,
        no_shell: None,
        python: as_asked.map(|asked| (asked, seen)),
    }
}

/// What a Python is asked that has to be the very one a shell was granted: its version, as
/// [`PYTHON`]'s command asks it, then the folder of its installation, which a virtual environment's
/// launcher says too. Two of one version are told apart by that.
const WHICH_PYTHON: &str = "-c \"import os, sys; print('Python', sys.version); \
                            print(ascii(os.path.normcase(os.path.abspath(sys.base_prefix))))\"";

/// The line on its installation in what a Python `said` to [`WHICH_PYTHON`]. None without one:
/// nothing says then which Python answered.
fn installation(said: &str) -> Option<&str> {
    let mut lines = said.lines().map(str::trim);
    lines.find(|line| line.starts_with(PYTHON.before_version))?;
    lines.next().filter(|line| !line.is_empty())
}

/// Asks the very `python` a shell was granted for its version with `run`, and `python` and
/// `python3` too, which have to be of the same installation: a model's commands name those. With
/// how that one itself did. Where the shell was
/// granted none, one that answers all the same, as in a user's folders, isn't what it gets: it is
/// never OK. `on_machine`: whether one that will do was found outside the sandbox.
async fn ask_python<F: Future<Output = Answer>>(
    python: Option<&FoundTool>,
    on_machine: bool,
    run: &impl Fn(String) -> F,
) -> (Result<String, Why>, Seen) {
    const NAMES: [&str; 2] = ["python", "python3"];
    let Some(python) = python else {
        let command = PYTHON.version_command;
        let judged = judge(&PYTHON, &run(command.to_owned()).await, on_machine);
        return (judged.and(Err(Why::NotFound)), Seen::Unknown);
    };
    let program = quoted(&python.folder.join("python.exe"));
    let named = NAMES.map(|name| run(format!("{name} {WHICH_PYTHON}")));
    let (own, named) = futures_util::future::join(
        run(format!("& {program} {WHICH_PYTHON}")),
        futures_util::future::join_all(named),
    )
    .await;
    let version = match judge(&PYTHON, &own, on_machine) {
        Ok(version) => version,
        Err(why) => {
            let seen = match why {
                Why::Hung => Seen::Hung,
                _ if why.no_answer() => Seen::Unknown,
                _ => Seen::NotStarted,
            };
            return (Err(why), seen);
        }
    };
    let wrong = NAMES.into_iter().zip(&named).find_map(|(name, answer)| {
        let same = || {
            let own = installation(&own.said);
            own.is_some() && installation(&answer.said) == own
        };
        match judge(&PYTHON, answer, on_machine) {
            Ok(theirs) if theirs == version && same() => None,
            Err(why) if why.no_answer() => Some(why),
            _ => Some(Why::NotBy(name)),
        }
    });
    match wrong {
        Some(why) => (Err(why), Seen::NotByName),
        None => (Ok(version), Seen::Started),
    }
}

/// `program` as PowerShell takes it literally: in its quotes, of which it knows these. With an
/// apostrophe, as in `O'Brien` or `O’Brien`, in double ones if they change nothing in it, which
/// the shell check reads too; else the apostrophes are doubled.
fn quoted(program: &Path) -> String {
    const APOSTROPHES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
    let program = program.to_string_lossy();
    if program.contains(APOSTROPHES)
        && !program.contains(['$', '`', '"', '\u{201c}', '\u{201d}', '\u{201e}'])
    {
        return format!("\"{program}\"");
    }
    let mut text = String::from("'");
    for c in program.chars() {
        text.push(c);
        if APOSTROPHES.contains(&c) {
            text.push(c);
        }
    }
    text + "'"
}

/// `proofkin doctor`'s lines on the tools, and whether all work in a shell has what it needs on
/// Windows. Elsewhere its verdict stays what it was without them. `missing`: the work drive that
/// isn't mounted, whose own line stands for the tools it took away.
pub(crate) async fn doctor_lines(missing: Option<&MissingDrive>) -> (Vec<String>, bool) {
    let (reports, no_shell) = check().await;
    let mut lines = Vec::new();
    if let Some(error) = no_shell {
        lines.push(format!("  A model's shell doesn't start here: {error:#}"));
    }
    lines.extend(tool_lines(&reports, missing));
    (lines, !cfg!(windows) || all_work_has_its_tools(&reports))
}

/// Whether `missing` explains why `report`'s tool is MISS: it isn't found and was on it, or is a
/// Rust that says no version whose toolchains were. A tool that answers otherwise, such as with
/// a version too old, is elsewhere.
pub(crate) fn explained(report: &ToolReport, missing: &MissingDrive) -> bool {
    let Some(why) = &report.why else {
        return false;
    };
    let no_toolchain = report.name == RUST.name && why.starts_with(&Why::NoVersion(None).text());
    (*why == Why::NotFound.text() && missing.explains(&report.name))
        || (no_toolchain && missing.has_toolchains())
}

/// The lines of `reports`, without the tools that `missing` explains.
fn tool_lines(reports: &[ToolReport], missing: Option<&MissingDrive>) -> Vec<String> {
    let gone = |report: &ToolReport| missing.is_some_and(|missing| explained(report, missing));
    let shown = reports.iter().filter(|report| !gone(report));
    shown.map(doctor_line).collect()
}

fn needed_for(report: &ToolReport) -> Option<NeededFor> {
    let tool = TOOLS.iter().find(|tool| tool.name == report.name)?;
    Some(tool.needed_for)
}

/// A tool's line: its version, or why it is missing, which work that stops, and what helps.
fn doctor_line(report: &ToolReport) -> String {
    let detail = if report.ok {
        let version = report.version.as_deref().unwrap_or_default();
        match report.size.filter(|_| report.brought) {
            Some(size) => {
                let size = crate::housekeeping::size_text(size);
                format!("{version} (brought by Proofkin, {size})")
            }
            None => version.to_owned(),
        }
    } else {
        let only = match needed_for(report) {
            Some(NeededFor::RustWork) => " (only Rust work needs it)",
            Some(NeededFor::NodeWork) => " (only Node.js work needs it)",
            Some(NeededFor::PythonWork) => " (only Python work needs it)",
            Some(NeededFor::AllWork) | None => "",
        };
        let why = report.why.as_deref().unwrap_or("missing");
        let help = report.help.as_deref().unwrap_or_default();
        format!("{why}{only}: {help}")
    };
    crate::setup::report_line(report.ok, &report.name, &detail)
}

/// Whether no tool is missing that all work in a shell needs. One that only Rust, Node.js or
/// Python work needs stops no other work.
fn all_work_has_its_tools(reports: &[ToolReport]) -> bool {
    let missing = reports.iter().filter(|report| !report.ok);
    missing
        .filter_map(needed_for)
        .all(|needed| needed != NeededFor::AllWork)
}

/// The most tools a peer's report may have, and the most characters of its texts.
const MAX_TOOLS: usize = 16;
const MAX_NAME: usize = 40;
const MAX_TEXT: usize = 200;

/// A peer's report, kept within bounds: its words are shown to the owner, without characters
/// that hide or that reorder the text around them.
pub(crate) fn cleaned(reports: Vec<ToolReport>) -> Vec<ToolReport> {
    let clean = |text: String, max: usize| {
        let shown = |c: &char| !c.is_control() && !crate::hidden::is_format(*c);
        let text: String = text.chars().filter(shown).collect();
        crate::team::clip(&text, max)
    };
    let kept = reports.into_iter().take(MAX_TOOLS);
    kept.map(|report| ToolReport {
        name: clean(report.name, MAX_NAME),
        version: report.version.map(|text| clean(text, MAX_NAME)),
        failed: report.failed.map(|text| clean(text, MAX_TEXT)),
        why: report.why.map(|text| clean(text, MAX_TEXT)),
        help: report.help.map(|text| clean(text, MAX_TEXT)),
        ..report
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::llm::policy::BuildTools;
    use crate::llm::policy::tools::{
        GIT, MSVC, NODE, POWERSHELL, WINDOWS_SDK, no_powershell, tests::FakeMachine,
    };

    /// What a tool printed in the sandbox, ending with `code`.
    fn said(text: &str, code: i64) -> Answer {
        Answer {
            said: text.to_owned(),
            code: Some(code),
            sandboxed: true,
            hung: false,
        }
    }

    /// The reports of all tools, on any OS, of which the ones in `answers` answer so and the
    /// others that they have a version that will do.
    async fn reports(answers: &[(&'static Tool, Answer)]) -> Vec<ToolReport> {
        let run = |command: &'static str| {
            let of = |tool: &&Tool| tool.version_command == command;
            let given = answers.iter().find(|(tool, _)| of(tool));
            let answer = given.map(|(_, answer)| answer.clone()).unwrap_or_else(|| {
                let tool = TOOLS.into_iter().find(|tool| of(tool)).unwrap();
                said(&format!("{}99.1.2", tool.before_version), 0)
            });
            async move { answer }
        };
        ask(TOOLS.into_iter(), &HashMap::new(), run).await
    }

    async fn report_of(tool: &'static Tool, answer: Answer) -> ToolReport {
        let mut reports = reports(&[(tool, answer)]).await;
        let at = reports.iter().position(|report| report.name == tool.name);
        reports.swap_remove(at.unwrap())
    }

    #[tokio::test]
    async fn a_tool_that_says_its_version_in_the_sandbox_is_ok_with_it() {
        // As each tool says it on a Windows worker.
        for (tool, text, code, version) in [
            (&POWERSHELL, "PowerShell 7.6.11", 0, "7.6.11"),
            (&NODE, "v24.18.0", 0, "24.18.0"),
            (&PYTHON, "Python 3.13.18 (main, Dec 15 2026)", 0, "3.13.18"),
            (&GIT, "git version 2.56.1.vfs.0.1", 0, "2.56.1.vfs.0.1"),
            (&RUST, "rustc 1.101.0 (0123abc 2026-10-01)", 0, "1.101.0"),
            (
                &MSVC,
                "Microsoft (R) Incremental Linker Version 14.52.37032.0\r\n\r\n usage: LINK",
                1100,
                "14.52.37032.0",
            ),
            (
                &WINDOWS_SDK,
                "Microsoft (R) Windows (R) Resource Compiler Version 10.0.10011.16384\r\n",
                0,
                "10.0.10011.16384",
            ),
        ] {
            let report = report_of(tool, said(text, code)).await;
            assert!(report.ok, "{report:?}");
            assert_eq!(report.version.as_deref(), Some(version));
            assert_eq!((report.why, report.help), (None, None));
        }
    }

    #[tokio::test]
    async fn a_tool_that_cant_be_started_in_the_sandbox_is_missing_with_that_reason() {
        let store = "ResourceUnavailable: Program 'node.exe' failed to run: An error occurred \
                     trying to start process 'C:\\Users\\me\\node.exe'. Access is denied.";
        for answer in [said(store, 1), said("bash: node: Permission denied", 126)] {
            let report = report_of(&NODE, answer).await;
            assert!(!report.ok);
            assert_eq!(report.version, None);
            let why = report.why.as_deref();
            assert_eq!(why, Some("it can't be started in the sandbox"));
            assert_eq!(report.help.as_deref(), Some(NODE.help));
        }

        // The sandbox hides a program it may not read: the machine has it all the same.
        let hidden = said(
            "node: The term 'node' is not recognized as a name of a cmdlet",
            1,
        );
        assert_eq!(judge(&NODE, &hidden, true), Err(Why::CantStart));
        assert_eq!(judge(&NODE, &hidden, false), Err(Why::NotFound));
    }

    #[tokio::test]
    async fn a_run_beside_the_sandbox_is_never_ok_and_what_helps_is_the_sandboxs() {
        let beside = Answer {
            sandboxed: false,
            ..said("v24.18.0", 0)
        };
        let ran_beside = report_of(&NODE, beside).await;
        let found = Outside {
            found: true,
            brought: None,
        };
        let no_sandbox = report(&NODE, Err(Why::NoSandbox), found);
        for report in [ran_beside, no_sandbox] {
            assert!(!report.ok, "{report:?}");
            assert_eq!(report.version, None);
            assert!(report.why.unwrap().contains("sandbox"));
            assert_ne!(report.help.as_deref(), Some(NODE.help));
        }
    }

    /// A check without an answer, for each of these reasons, leaves PowerShell 7 MISS, but is no
    /// reason to refuse work while the machine has one (#4895).
    fn refuses_work(why: Why, found: bool) -> bool {
        let outside = Outside {
            found,
            brought: None,
        };
        let line = report(&POWERSHELL, Err(why), outside);
        assert!(!line.ok && line.help.is_some(), "{line:?}");
        assert!(doctor_line(&line).starts_with("  MISS PowerShell 7"));
        no_powershell(Some(&[line])).is_some()
    }

    /// Without a sandbox a model gets no shell, so its work needs no PowerShell 7.
    #[test]
    fn a_host_without_a_sandbox_refuses_no_work_with_or_without_a_powershell_7() {
        assert!(!refuses_work(Why::NoSandbox, true));
        assert!(!refuses_work(Why::NoSandbox, false));
    }

    #[test]
    fn a_command_beside_the_sandbox_refuses_no_work_while_the_machine_has_powershell_7() {
        assert!(!refuses_work(Why::NotSandboxed, true));
        assert!(refuses_work(Why::NotSandboxed, false));
    }

    #[test]
    fn a_check_that_hung_refuses_no_work_while_the_machine_has_powershell_7() {
        assert!(!refuses_work(Why::Hung, true));
        assert!(refuses_work(Why::Hung, false));
        // What the sandbox did say counts.
        assert!(refuses_work(Why::CantStart, true));
    }

    /// A Copilot CLI that is missing or failed isn't a sandbox to mend: doctor says which it is.
    #[test]
    fn a_shell_that_didnt_start_is_blamed_on_the_sandbox_only_when_the_host_has_none() {
        let of =
            |error: anyhow::Error| report(&NODE, Err(Why::no_shell(&error)), Outside::default());
        let no_sandbox = of(NoSandbox("no bwrap".to_owned()).into());
        assert!(no_sandbox.why.unwrap().contains("sandbox"));
        assert!(!no_sandbox.help.unwrap().contains("doctor"));

        let error = || anyhow::anyhow!("the Copilot CLI didn't start a shell in 120 seconds");
        let no_shell = of(error());
        assert_eq!(
            no_shell.why.as_deref(),
            Some("a model's shell didn't start")
        );
        assert!(no_shell.help.unwrap().contains("proofkin doctor"));
        assert!(no_shell.no_answer && !no_shell.no_sandbox);
        assert!(!refuses_work(Why::no_shell(&error()), true));
        assert!(refuses_work(Why::no_shell(&error()), false));
    }

    #[tokio::test]
    async fn a_version_said_by_a_command_that_failed_or_by_a_preview_is_missing() {
        for (tool, text, code, expected) in [
            (
                &NODE,
                "v24.18.0\nsomething broke",
                3,
                "it said its version but failed (exit code 3)",
            ),
            (
                &POWERSHELL,
                "PowerShell 7.8.0-rc.1",
                0,
                "7.8.0-rc.1 is a preview: it needs a release",
            ),
        ] {
            let report = report_of(tool, said(text, code)).await;
            assert!(!report.ok && report.version.is_none(), "{report:?}");
            assert_eq!(report.why.as_deref(), Some(expected));
            assert_eq!(report.help.as_deref(), Some(tool.help));
        }
    }

    /// Cut short, say, or in a newer CLI's words. Of the linker too, which fails as it says it.
    #[test]
    fn a_version_without_how_its_command_ended_isnt_ok_and_refuses_no_work() {
        for (tool, text) in [
            (&POWERSHELL, "PowerShell 7.7.1"),
            (
                &MSVC,
                "Microsoft (R) Incremental Linker Version 14.52.37032.0",
            ),
        ] {
            let unended = Answer {
                code: None,
                ..said(text, 0)
            };
            assert_eq!(judge(tool, &unended, true), Err(Why::NoEnd));
        }
        assert!(!refuses_work(Why::NoEnd, true));
        assert!(refuses_work(Why::NoEnd, false));
    }

    #[tokio::test]
    async fn a_tool_that_hung_is_missing_even_if_it_said_its_version() {
        let hung = Answer {
            hung: true,
            code: None,
            ..said("v24.18.0", 0)
        };
        let report = report_of(&NODE, hung).await;
        assert!(!report.ok);
        let why = report.why.as_deref();
        assert_eq!(why, Some("it didn't answer in 60 seconds and was stopped"));
    }

    #[tokio::test]
    async fn a_version_that_wont_do_is_missing_and_says_which_is_needed() {
        // Without a `pwsh`, the shell itself is Windows PowerShell.
        for (tool, text, expected) in [
            (
                &NODE,
                "v16.20.2",
                "16.20.2 is too old: it needs 18.0.0 or later",
            ),
            (
                &POWERSHELL,
                "PowerShell 5.1.26100.10248",
                "5.1.26100.10248 is too old: it needs 7.4.0 or later",
            ),
        ] {
            let report = report_of(tool, said(text, 0)).await;
            assert!(!report.ok);
            assert_eq!(report.why.as_deref(), Some(expected));
            assert_eq!(report.help.as_deref(), Some(tool.help));
        }
    }

    /// What a model's shell has of Python on `machine`, and how many checks that took. Its
    /// PowerShell 7 answers, and a command that names a Python does as `answers` says of the one
    /// the shell was granted: `first` in the first check, then the one found.
    async fn python_line(
        machine: &FakeMachine,
        first: Option<&FoundTool>,
        answers: impl Fn(&str, Option<&FoundTool>) -> Answer,
    ) -> (ToolReport, usize) {
        let search = machine.search(true);
        let (checks, first) = (Cell::new(0), RefCell::new(first.cloned()));
        let check = async || {
            checks.set(checks.get() + 1);
            let python = first.take().or_else(|| PYTHON.search(&search));
            let run = |command: String| {
                let answer = match command == POWERSHELL.version_command {
                    true => said("PowerShell 7.7.1", 0),
                    false => answers(&command, python.as_ref()),
                };
                async move { answer }
            };
            let tools = vec![&POWERSHELL, &PYTHON];
            check_in(tools, HashMap::new(), python.clone(), run).await
        };
        let (mut reports, _) = settled(check, async || PYTHON.search(&search)).await;
        assert_eq!(reports.len(), 2);
        (reports.remove(1), checks.get())
    }

    /// What a Python of this `version` answers, by whichever name.
    fn works(version: &str) -> Answer {
        said(&format!("Python {version}\r\n'c:\\\\python'\r\n"), 0)
    }

    /// The machine's own Python answers `own`, Proofkin's copy that it works.
    fn or_copy(own: Answer) -> impl Fn(&str, Option<&FoundTool>) -> Answer {
        move |_, python| match python.is_some_and(|python| python.brought) {
            true => works("3.13.18"),
            false => own.clone(),
        }
    }

    fn denied() -> Answer {
        said("Program 'python.exe' failed to run: Access is denied.", 1)
    }

    fn hung() -> Answer {
        Answer {
            hung: true,
            ..Answer::default()
        }
    }

    /// Issue #4894: one for all users that the sandbox doesn't start gives way to Proofkin's copy.
    #[tokio::test]
    async fn a_python_for_all_users_that_fails_in_the_sandbox_gives_way_to_proofkins_copy() {
        let machine = FakeMachine::new();
        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let of = |machine: &FakeMachine| {
            let found = PYTHON.search(&machine.search(true));
            found.map(|found| (found.folder, found.brought))
        };
        let starts = or_copy(works("3.13.1"));
        let (line, checks) = python_line(&machine, None, starts).await;
        assert!(line.ok && checks == 1, "{line:?}");
        assert_eq!(of(&machine), Some((own, false)));

        // Without a copy it is MISS, and the machine has none that will do.
        let (line, checks) = python_line(&machine, None, or_copy(denied())).await;
        assert!(!line.ok && !line.brought && checks == 1, "{line:?}");
        let why = line.why.as_deref();
        assert_eq!(why, Some("it can't be started in the sandbox"));
        assert_eq!(of(&machine), None);

        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        machine.install("Program Files/Python311", "python.exe", "Python 3.11.9");
        let copy = machine.bring(&PYTHON);
        let (line, checks) = python_line(&machine, None, or_copy(denied())).await;
        assert!(line.ok && line.brought && checks == 3, "{line:?}");
        assert_eq!(line.version.as_deref(), Some("3.13.18"));
        assert_eq!(of(&machine), Some((copy, true)));
    }

    /// Issue #4894: an install may end while a shell starts.
    #[tokio::test]
    async fn a_check_judges_the_very_python_its_shell_was_granted_not_the_one_found_since() {
        let machine = FakeMachine::new();
        let find = || PYTHON.search(&machine.search(true)).unwrap();
        machine.install("Program Files/Python311", "python.exe", "Python 3.11.9");
        let older = find();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let newer = find();
        assert_ne!(older, newer);

        let asked = RefCell::new(Vec::new());
        let answers = |command: &str, python: Option<&FoundTool>| {
            asked.borrow_mut().push(command.to_owned());
            match python == Some(&older) {
                true => denied(),
                false => works("3.13.1"),
            }
        };
        let (line, checks) = python_line(&machine, Some(&older), answers).await;
        assert!(line.ok && checks == 2, "{line:?}");
        assert!(!PYTHON.starts(&older) && PYTHON.starts(&newer));
        let program = quoted(&older.folder.join("python.exe"));
        let asked = asked.into_inner();
        assert!(asked[..3].iter().any(|command| command.contains(&program)));
    }

    /// Issue #4894: each run would else wait for it, with a copy there that works.
    #[tokio::test]
    async fn a_python_that_hangs_twice_gives_way_for_a_while_but_not_to_nothing() {
        let machine = FakeMachine::new();
        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let find = || PYTHON.search(&machine.search(true)).unwrap();
        let found = find();
        let (line, checks) = python_line(&machine, None, or_copy(hung())).await;
        assert!(!line.ok && checks == 2, "{line:?}");
        assert_eq!(find().folder, own, "it is the only one");

        // Once is no reason, as on a busy machine.
        PYTHON.note_start(&PYTHON.asked(&found), true);
        let copy = machine.bring(&PYTHON);
        let times = Cell::new(0);
        let once = |_: &str, _: Option<&FoundTool>| {
            times.set(times.get() + 1);
            match times.get() > 3 {
                true => works("3.13.1"),
                false => hung(),
            }
        };
        let (line, checks) = python_line(&machine, Some(&found), once).await;
        assert!(!line.brought && checks == 2, "{line:?}");

        let (line, checks) = python_line(&machine, None, or_copy(hung())).await;
        assert!(line.ok && line.brought && checks == 3, "{line:?}");
        assert_eq!(find().folder, copy);
        assert!(PYTHON.starts(&found), "it isn't rejected for good");
    }

    /// Issue #4894: as by an installer. What the old program did says nothing of the new one.
    #[tokio::test]
    async fn a_python_replaced_while_a_check_asks_it_is_judged_by_another_check() {
        let machine = FakeMachine::new();
        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let found = PYTHON.search(&machine.search(true)).unwrap();
        for (minutes, before, after) in [
            (1, denied(), works("3.13.1")),
            (2, works("3.13.1"), denied()),
        ] {
            let asked = Cell::new(0);
            let answers = |_: &str, _: Option<&FoundTool>| {
                asked.set(asked.get() + 1);
                if asked.get() > 3 {
                    return after.clone();
                }
                let program = std::fs::File::options()
                    .write(true)
                    .open(own.join("python.exe"))
                    .unwrap();
                let at = std::time::Duration::from_secs(minutes * 60);
                program
                    .set_modified(std::time::SystemTime::UNIX_EPOCH + at)
                    .unwrap();
                before.clone()
            };
            let (line, checks) = python_line(&machine, Some(&found), answers).await;
            assert_eq!((line.ok, checks), (after.code == Some(0), 2), "{line:?}");
            assert_eq!(PYTHON.starts(&found), line.ok);
        }
    }

    /// Where nothing answers, the shell is why, and no Python is judged by that.
    #[tokio::test]
    async fn a_python_isnt_blamed_when_no_tool_in_its_shell_answers() {
        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let python = PYTHON.search(&machine.search(true));
        let run = |_: String| async { hung() };
        let tools = vec![&POWERSHELL, &PYTHON];
        let checked = check_in(tools, HashMap::new(), python, run).await;
        assert_eq!(checked.python.unwrap().1, Seen::Unknown);
    }

    /// Issue #4894: a model's command may name either, and two installations may have one version.
    #[tokio::test]
    async fn python_is_ok_only_when_python3_runs_it_too() {
        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let found = PYTHON.search(&machine.search(true)).unwrap();
        let store = "python3: The term 'python3' is not recognized as a name of a cmdlet";
        let own = said("Python 3.13.1\r\n'c:\\\\python313'\r\n", 0);
        let (line, _) = python_line(&machine, None, |_, _| own.clone()).await;
        assert!(line.ok, "{line:?}");
        for other in [
            said(store, 1),
            said("Python 3.12.1\r\n'c:\\\\python313'\r\n", 0),
            said("Python 3.13.1\r\n'c:\\\\another'\r\n", 0),
            said("Python 3.13.1\r\n", 0),
        ] {
            let answers =
                |command: &str, _: Option<&FoundTool>| match command.starts_with("python3") {
                    true => other.clone(),
                    false => own.clone(),
                };
            let (line, checks) = python_line(&machine, None, answers).await;
            assert!(!line.ok && checks == 1, "{line:?}");
            let why = "it starts in the sandbox, but `python3` doesn't run it";
            assert_eq!(line.why.as_deref(), Some(why));
            assert!(PYTHON.starts(&found), "the install itself is fine");
        }
        let (line, _) = python_line(&machine, None, |_, _| said("Python 3.13.1", 0)).await;
        assert!(!line.ok, "none says which one it is: {line:?}");
    }

    /// Issue #4894: doctor mustn't send its reader to doctor, nor a boss get only a part.
    #[test]
    fn what_helps_a_python_that_its_names_dont_run_is_something_to_do() {
        for (name, part) in [("python", "PATH"), ("python3", "%LOCALAPPDATA%")] {
            let line = report(&PYTHON, Err(Why::NotBy(name)), Outside::default());
            let help = line.help.clone().unwrap();
            assert!(help.contains(part) && !help.contains("doctor"), "{help}");
            assert_eq!(cleaned(vec![line.clone()]), [line]);
        }
    }

    /// Issue #4894: a model's `python3` works with the copy, and wouldn't with the new one.
    #[tokio::test]
    async fn a_python_that_its_names_dont_run_doesnt_take_the_place_of_one_that_works() {
        let machine = FakeMachine::new();
        let copy = machine.bring(&PYTHON);
        let (line, _) = python_line(&machine, None, or_copy(denied())).await;
        assert!(line.ok && line.brought, "{line:?}");
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let used = || {
            let tools = BuildTools::locate(None, Some(&machine.search(true)));
            tools.python.unwrap().folder
        };
        for other in [denied(), hung()] {
            let answers =
                |command: &str, _: Option<&FoundTool>| match command.starts_with("python3") {
                    true => other.clone(),
                    false => works("3.13.1"),
                };
            let (line, checks) = python_line(&machine, None, answers).await;
            assert!(!line.ok && !line.brought && checks == 1, "{line:?}");
            assert_eq!(used(), copy);
        }
        python_line(&machine, None, or_copy(works("3.13.1"))).await;
        assert_ne!(used(), copy, "both names run it now");
    }

    /// One that the shell check refused would never answer.
    #[cfg(windows)]
    #[test]
    fn the_shell_check_lets_the_very_python_say_its_version_whatever_its_folder_is_named() {
        let machine = FakeMachine::new();
        for name in [
            "Zoë O'Brien",
            "Zoë O’Brien",
            "$5",
            "$5 O'Brien",
            "$5 O’Brien",
        ] {
            let at = format!("Program Files/Python313 {name}");
            let program = machine.install(&at, "python.exe", "").join("python.exe");
            let dir = tempfile::tempdir().unwrap();
            let workspace = crate::llm::policy::Workspace::new(dir.path()).unwrap();
            let workspace = workspace.with_program(Some(&program));
            let command = format!("& {} {WHICH_PYTHON}", quoted(&program));
            assert_eq!(workspace.check_command(&command), None, "{command}");
            let beside = quoted(&program.with_file_name("pythonw.exe"));
            let refused = workspace.check_command(&format!("& {beside} {WHICH_PYTHON}"));
            assert!(refused.is_some(), "{beside}");
        }
    }

    /// Issue #4894: as one in a user's folders that the sandbox happens to start.
    #[tokio::test]
    async fn a_python_that_answers_but_isnt_one_the_shell_gets_is_never_ok() {
        let mut machine = FakeMachine::new();
        let user = machine.install("Users/ann/Python313", "python.exe", "Python 3.13.1");
        machine.path.push(user);
        let answers = or_copy(said("Python 3.13.1", 0));
        let (line, _) = python_line(&machine, None, answers).await;
        assert!(!line.ok && line.version.is_none(), "{line:?}");
        assert_eq!(line.why.as_deref(), Some("not found"));
        assert_eq!(line.help.as_deref(), Some(PYTHON.help));
    }

    #[test]
    fn another_program_of_a_tools_name_is_not_the_tool() {
        let gits_link = said("link: missing operand\nTry 'link --help' for more.", 1);
        assert_eq!(
            judge(&MSVC, &gits_link, false),
            Err(Why::NoVersion(Some(1)))
        );
        let coreutils = said("link (GNU coreutils) 8.32", 0);
        assert_eq!(
            judge(&MSVC, &coreutils, false),
            Err(Why::NoVersion(Some(0)))
        );
    }

    #[tokio::test]
    async fn a_missing_tool_that_only_rust_or_node_work_needs_stops_no_other_work() {
        let missing = || said("bash: command not found", 127);
        let reports_without = |tool| async move { reports(&[(tool, missing())]).await };
        for tool in [&RUST, &MSVC, &WINDOWS_SDK, &NODE, &PYTHON] {
            let reports = reports_without(tool).await;
            assert_eq!(reports.iter().filter(|report| !report.ok).count(), 1);
            assert!(all_work_has_its_tools(&reports), "{}", tool.name);
        }
        for tool in [&POWERSHELL, &GIT] {
            let reports = reports_without(tool).await;
            assert!(!all_work_has_its_tools(&reports), "{}", tool.name);
        }
    }

    #[tokio::test]
    async fn doctor_has_a_line_a_tool_with_its_version_or_the_one_command_that_helps() {
        let answers = [
            (&POWERSHELL, said("PowerShell 7.1.0", 0)),
            (&NODE, said("v26.15.1", 0)),
            (&PYTHON, said("Python 3.10.4", 0)),
            (&RUST, said("bash: rustc: command not found", 127)),
        ];
        let mut reports = reports(&answers).await;
        reports[1].brought = true;
        reports[1].size = Some(90 << 20);
        let lines: Vec<String> = reports.iter().map(doctor_line).collect();
        assert_eq!(
            lines[..5],
            [
                "  MISS PowerShell 7           7.1.0 is too old: it needs 7.4.0 or later: winget \
                 install --id Microsoft.PowerShell -e --source winget --installer-type wix",
                "  OK   Node.js                26.15.1 (brought by Proofkin, 90 MiB)",
                "  MISS Python                 3.10.4 is too old: it needs 3.11.0 or later (only \
                 Python work needs it): install Python 3.11 or later for all users \
                 (https://www.python.org/downloads/windows/)",
                "  OK   Git                    99.1.2",
                "  MISS Rust                   not found (only Rust work needs it): install Rust \
                 with rustup (https://rustup.rs)",
            ]
        );
        assert_eq!(lines.len(), TOOLS.len());
    }

    /// #5056: no advice to install what is on the missing work drive; the rest stays.
    #[tokio::test]
    async fn doctor_gives_no_advice_to_install_tools_a_missing_work_drive_took_away() {
        use crate::work_drive::missing::tests::missing_w;
        let not_found = || said("bash: command not found", 127);
        let gone = [
            (&NODE, not_found()),
            (&RUST, not_found()),
            (&MSVC, not_found()),
        ];
        let reports_gone = reports(&gone).await;
        let missed = |reports: &[ToolReport], missing: Option<&MissingDrive>| {
            let lines = tool_lines(reports, missing);
            let missed = lines.iter().filter(|line| line.starts_with("  MISS"));
            missed.cloned().collect::<Vec<_>>().join("\n")
        };
        let said = missed(&reports_gone, Some(&missing_w(true)));
        assert_eq!(said.lines().count(), 1, "{said}");
        assert!(said.contains(MSVC.help), "{said}");
        let said = missed(&reports_gone, Some(&missing_w(false)));
        assert!(
            said.contains(NODE.help) && !said.contains(RUST.help),
            "{said}"
        );
        let said = missed(&reports_gone, None);
        for tool in [&NODE, &RUST, &MSVC] {
            assert!(said.contains(tool.help), "{said}");
        }

        let hung = Answer {
            hung: true,
            ..not_found()
        };
        let said = missed(&reports(&[(&RUST, hung)]).await, Some(&missing_w(true)));
        assert!(said.contains("didn't answer"), "{said}");
    }

    /// #5056: a tool that is there and won't do is no fault of the missing work drive, though
    /// one of its name was there too; a rustup that finds no toolchain is.
    #[tokio::test]
    async fn doctor_keeps_what_is_wrong_with_a_tool_that_isnt_on_the_missing_work_drive() {
        let missing = crate::work_drive::missing::tests::missing_w(true);
        for (tool, answer, why) in [
            (&NODE, said("v16.20.2", 0), "is too old"),
            (
                &POWERSHELL,
                said("PowerShell 7.8.0-rc.1", 0),
                "is a preview",
            ),
            (&NODE, said("Permission denied", 126), "can't be started"),
            (&NODE, said("v24.18.0", 3), "but failed (exit code 3)"),
            (&NODE, said("a syntax error", 1), "said no version"),
            (&GIT, said("git: command not found", 127), "not found"),
            (&RUST, said("Permission denied", 126), "can't be started"),
        ] {
            let lines = tool_lines(&reports(&[(tool, answer)]).await, Some(&missing));
            let kept = |line: &String| line.starts_with("  MISS") && line.contains(why);
            assert!(lines.iter().any(kept), "{} {why}: {lines:#?}", tool.name);
        }
        let no_toolchain = said("error: could not create home directory", 1);
        let lines = tool_lines(&reports(&[(&RUST, no_toolchain)]).await, Some(&missing));
        assert!(
            !lines.iter().any(|line| line.contains("MISS")),
            "{lines:#?}"
        );
    }

    #[test]
    fn a_peers_report_is_kept_within_bounds() {
        let long = Some("x\n\u{1b}\u{202e}\u{200b}".repeat(500));
        let report = ToolReport {
            name: "Node\u{202e}\u{1b}[31m\u{2066}.js\u{feff}".to_owned(),
            version: long.clone(),
            failed: long.clone(),
            why: long.clone(),
            help: long,
            ..ToolReport::default()
        };
        let kept = cleaned(vec![report; 40]);
        assert_eq!(kept.len(), MAX_TOOLS);
        assert_eq!(kept[0].name, "Node[31m.js");
        let ToolReport {
            version,
            failed,
            why,
            help,
            ..
        } = &kept[0];
        for (text, most) in [
            (version, MAX_NAME),
            (failed, MAX_TEXT),
            (why, MAX_TEXT),
            (help, MAX_TEXT),
        ] {
            let text = text.as_deref().unwrap();
            assert_eq!(text.chars().count(), most);
            assert!(text.chars().all(|c| c == 'x' || c == '…'), "{text:?}");
        }
        let help = POWERSHELL.help.to_owned();
        let own = ToolReport {
            help: Some(help),
            ..ToolReport::default()
        };
        assert_eq!(cleaned(vec![own.clone()]), [own], "ours are kept whole");
    }
}
