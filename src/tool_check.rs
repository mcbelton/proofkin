//! Whether a model's shell has the tools it needs ([`TOOLS`], #4895), checked where it needs
//! them: each tool says its version in a session of the Copilot CLI with a step's sandbox and
//! `PATH` ([`StepShell`]). A tool that runs beside the sandbox may not start in it, so only an
//! answer the CLI says came from the sandbox makes a tool OK. `proofkin doctor` prints what is
//! found ([`doctor_lines`]), and a worker tells its boss ([`ToolCheck`]).

use std::collections::HashMap;
use std::sync::Mutex;

use futures_util::future::BoxFuture;

use crate::llm::copilot::UPDATE_CLI;
use crate::llm::copilot::step_shell::{Answer, NoSandbox, RUN_LIMIT, StepShell};
use crate::llm::policy::tools::{
    FoundTool, NeededFor, PYTHON, RUST, Search, TOOLS, Tool, Version, version_in,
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

/// What the machine has of the tools, by name.
fn outside() -> HashMap<&'static str, Outside> {
    let search = Search::here();
    let found = TOOLS.iter().filter_map(|tool| {
        let found = tool.search(&search)?;
        let size = || crate::resources::folder_size(&found.folder);
        let outside = Outside {
            found: true,
            brought: found.brought.then(size),
        };
        Some((tool.name, outside))
    });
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

/// What a check found: each tool's report, why no shell started, if none did (each tool is MISS
/// then), and the Python found outside the sandbox.
type Checked = (Vec<ToolReport>, Option<anyhow::Error>, Option<FoundTool>);

/// Checks the tools in the sandbox of a step's shell ([`Checked`]).
async fn check() -> (Vec<ToolReport>, Option<anyhow::Error>) {
    settled(check_once, &Search::here()).await
}

/// What `check` finds: again each time a Python of the machine doesn't start in the sandbox and
/// another, which `search` finds then, takes its place, Proofkin's copy last.
async fn settled<F: Future<Output = Checked>>(
    check: impl Fn() -> F,
    search: &Search<'_>,
) -> (Vec<ToolReport>, Option<anyhow::Error>) {
    loop {
        let (mut reports, no_shell, python) = check().await;
        if !note_python(&mut reports, python.as_ref(), search) {
            return (reports, no_shell);
        }
    }
}

/// Keeps whether the Python `found` outside the sandbox started in it, by its line in `reports`,
/// if that says: one of the machine that didn't is no longer used ([`Tool::note_start`]). Returns
/// whether there is another to check then. One that answered without being `found`, as in a
/// user's folders, isn't what the shell gets: it is never OK.
fn note_python(reports: &mut [ToolReport], found: Option<&FoundTool>, search: &Search<'_>) -> bool {
    let mut lines = reports.iter_mut();
    let Some(line) = lines.find(|line| line.name == PYTHON.name) else {
        return false;
    };
    let Some(found) = found else {
        if line.ok {
            *line = report(&PYTHON, Err(Why::NotFound), Outside::default());
        }
        return false;
    };
    if line.no_answer || line.no_sandbox {
        return false;
    }
    PYTHON.note_start(found, line.ok);
    !line.ok && !found.brought && PYTHON.search(search).is_some()
}

async fn check_once() -> Checked {
    let outside = tokio::task::spawn_blocking(|| (outside(), PYTHON.search(&Search::here())));
    let shell = StepShell::open().await;
    let (outside, python) = outside.await.unwrap_or_default();
    match shell {
        Ok(shell) => {
            let reports = ask(needed(), &outside, |command| shell.run(command)).await;
            shell.close().await;
            (reports, None, python)
        }
        Err(error) => {
            let reports = needed().map(|tool| {
                let outside = outside.get(tool.name).copied().unwrap_or_default();
                report(tool, Err(Why::no_shell(&error)), outside)
            });
            (reports.collect(), Some(error), python)
        }
    }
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

/// The lines of `reports`, without the tools that `missing` explains: those not found that were
/// on it, and a Rust that says no version whose toolchains were. A tool that answers otherwise,
/// such as with a version too old, is elsewhere, and keeps its line.
fn tool_lines(reports: &[ToolReport], missing: Option<&MissingDrive>) -> Vec<String> {
    let (not_found, no_version) = (Why::NotFound.text(), Why::NoVersion(None).text());
    let explained = |report: &ToolReport| {
        let (Some(missing), Some(why)) = (missing, &report.why) else {
            return false;
        };
        let no_toolchain = report.name == RUST.name && why.starts_with(&no_version);
        (*why == not_found && missing.explains(&report.name))
            || (no_toolchain && missing.has_toolchains())
    };
    let shown = reports.iter().filter(|report| !explained(report));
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
    use super::*;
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

    /// What a model's shell has of Python on `machine`, whose own doesn't start in the sandbox as
    /// `own` says, and how many checks that took.
    async fn python_line(machine: &FakeMachine, own: &Answer) -> (ToolReport, usize) {
        let search = machine.search(true);
        let checks = std::cell::Cell::new(0);
        let check = async || {
            checks.set(checks.get() + 1);
            let found = PYTHON.search(&search);
            let brought = found.as_ref().is_some_and(|found| found.brought);
            let answer = match brought {
                true => said("Python 3.13.18", 0),
                false => own.clone(),
            };
            let outside = Outside {
                found: found.is_some(),
                brought: brought.then_some(8),
            };
            let line = report(&PYTHON, judge(&PYTHON, &answer, outside.found), outside);
            (vec![line], None, found)
        };
        let (mut reports, _) = settled(check, &search).await;
        (reports.remove(0), checks.get())
    }

    /// Issue #4894: one for all users that the sandbox doesn't start gives way to Proofkin's copy.
    #[tokio::test]
    async fn a_python_for_all_users_that_fails_in_the_sandbox_gives_way_to_proofkins_copy() {
        let denied = said("Program 'python.exe' failed to run: Access is denied.", 1);
        let machine = FakeMachine::new();
        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let of = |machine: &FakeMachine| {
            let found = PYTHON.search(&machine.search(true));
            found.map(|found| (found.folder, found.brought))
        };

        // No answer says nothing of it, and one that starts is kept.
        let hung = Answer {
            hung: true,
            ..Answer::default()
        };
        for (answer, ok) in [(hung, false), (said("Python 3.13.1", 0), true)] {
            let (line, checks) = python_line(&machine, &answer).await;
            assert_eq!((line.ok, checks), (ok, 1), "{line:?}");
            assert_eq!(of(&machine), Some((own.clone(), false)));
        }

        // Without a copy it is MISS, and the machine has none that will do.
        let (line, checks) = python_line(&machine, &denied).await;
        assert!(!line.ok && !line.brought && checks == 1, "{line:?}");
        let why = line.why.as_deref();
        assert_eq!(why, Some("it can't be started in the sandbox"));
        assert_eq!(of(&machine), None);

        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        machine.install("Program Files/Python311", "python.exe", "Python 3.11.9");
        let copy = machine.bring(&PYTHON);
        let (line, checks) = python_line(&machine, &denied).await;
        assert!(line.ok && line.brought && checks == 3, "{line:?}");
        assert_eq!(line.version.as_deref(), Some("3.13.18"));
        assert_eq!(of(&machine), Some((copy, true)));
    }

    /// Issue #4894: as one in a user's folders that the sandbox happens to start.
    #[tokio::test]
    async fn a_python_that_answers_but_isnt_one_the_shell_gets_is_never_ok() {
        let mut machine = FakeMachine::new();
        let user = machine.install("Users/ann/Python313", "python.exe", "Python 3.13.1");
        machine.path.push(user);
        let (line, _) = python_line(&machine, &said("Python 3.13.1", 0)).await;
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
