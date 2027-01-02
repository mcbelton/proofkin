//! The one table of the tools a model's sandboxed shell needs ([`TOOLS`], #4895): for each, the
//! versions that will do, whether Proofkin brings it, how it is found, the folders the sandbox
//! may read and run, the one the shell's `PATH` starts with, and what helps when it is missing.
//! [`BuildTools`] and [`RustToolchain`] hold what is found; their grants
//! ([`RustToolchain::readable`]) and the Copilot CLI's `PATH` ([`BuildTools::first_on_path`])
//! are read through the table.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::{OsStr, OsString};
use std::hash::{Hash, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use super::{
    BuildTools, RustToolchain, in_folder_named, is_within, nameable_folder, without_verbatim,
};
use crate::brought_tools::{self, InUse};
use crate::github_events::tree::Tree;
use crate::protocol::ToolReport;

/// A version's first three numbers.
pub type Version = [u64; 3];

/// A row of [`TOOLS`]: a tool a model's shell needs.
pub struct Tool {
    pub name: &'static str,
    /// The work that can't do without it.
    pub needed_for: NeededFor,
    /// Only a Windows worker's shell needs it.
    pub windows_only: bool,
    /// The oldest version that will do. None: any that answers.
    pub oldest: Option<Version>,
    pub found_by: FoundBy,
    /// Proofkin's own copy for a Windows machine without one that will do. None: the machine
    /// must have it.
    pub brought: Option<Brought>,
    /// The folders the sandbox may read and run for it, never write.
    pub(super) folders: fn(&RustToolchain, &BuildTools) -> Vec<PathBuf>,
    /// The folder the shell's `PATH` starts with for it.
    pub(super) first_on_path: fn(&BuildTools) -> Option<&FoundTool>,
    /// The command that has it say its version in a model's shell ([`crate::tool_check`]).
    pub version_command: &'static str,
    /// What comes before the version in the line that says it. Another program of the same
    /// name, such as the `link` that Git for Windows has, says something else.
    pub before_version: &'static str,
    /// Whether that command fails even when it says the version.
    pub version_fails: bool,
    /// The command or sentence that helps when it is missing.
    pub help: &'static str,
}

/// The work that can't do without a [`Tool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeededFor {
    /// All work in a shell.
    AllWork,
    /// Work that runs Node.js.
    NodeWork,
    /// Work that runs Python.
    PythonWork,
    /// Work that builds Rust.
    RustWork,
}

/// How a [`Tool`] is found on the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundBy {
    /// Installed for all users: `program`, in a folder of `folder` in Program Files (empty: of
    /// Program Files itself) whose name starts with `named`, in lowercase. An install from the
    /// Microsoft Store or for one user isn't there: the sandbox can't start those.
    ProgramFiles {
        folder: &'static str,
        named: &'static str,
        program: &'static str,
    },
    /// The first program on `PATH` with one of these names, the earlier name first in a folder.
    Path(&'static [&'static str]),
    /// As [`RustToolchain::locate`] finds it.
    RustHomes,
    /// As [`super::FoundLinker`]'s discovery finds it.
    Msvc,
}

/// The copy of a tool that Proofkin brings, always in one fixed version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Brought {
    /// Its folder's name in [`tools_folder`].
    pub name: &'static str,
    pub version: &'static str,
    /// Its program, right in the copy's folder ([`Self::folder`]).
    pub program: &'static str,
    /// Its archive for each Windows architecture.
    pub archives: [Archive; 2],
}

/// The archive of a [`Brought`] tool for one Windows architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Archive {
    /// As [`std::env::consts::ARCH`] names it.
    pub arch: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    /// The folder in the archive that holds the tool. What is in it goes right in the copy's
    /// folder ([`Brought::folder`]). None: the archive has the tool at its top.
    pub root: Option<&'static str>,
}

impl Brought {
    /// The copy's folder in `tools` ([`tools_folder`]): `<name>/<version>`.
    pub fn folder(&self, tools: &Path) -> PathBuf {
        tools.join(self.name).join(self.version)
    }

    pub fn archive(&self, arch: &str) -> Option<&Archive> {
        self.archives.iter().find(|archive| archive.arch == arch)
    }

    /// Whether `found` is a copy of another version, which another release brought: it is used
    /// while the named one isn't there.
    pub(crate) fn is_other(&self, found: &FoundTool) -> bool {
        found.brought && found.folder.file_name() != Some(OsStr::new(self.version))
    }
}

/// How Node.js is named on `PATH`: on Windows a version manager may have only a script there.
pub(crate) const NODE_NAMES: &[&str] = if cfg!(windows) {
    &["node.exe", "node.cmd"]
} else {
    &["node"]
};
const GIT_NAMES: &[&str] = if cfg!(windows) {
    &["git.exe"]
} else {
    &["git"]
};

/// The tools, in the order their folders go on the shell's `PATH`.
pub static TOOLS: [&Tool; 7] = [
    &POWERSHELL,
    &NODE,
    &PYTHON,
    &GIT,
    &RUST,
    &MSVC,
    &WINDOWS_SDK,
];

/// Windows PowerShell 5.1 never counts: it takes what a program writes to its error stream
/// under `2>&1` for a failure.
pub static POWERSHELL: Tool = Tool {
    name: "PowerShell 7",
    needed_for: NeededFor::AllWork,
    windows_only: true,
    oldest: Some([7, 4, 0]),
    found_by: FoundBy::ProgramFiles {
        folder: "PowerShell",
        named: "",
        program: "pwsh.exe",
    },
    brought: Some(Brought {
        name: "powershell",
        version: "7.7.1",
        program: "pwsh.exe",
        archives: [
            Archive {
                arch: "x86_64",
                name: "PowerShell-7.7.1-win-x64.zip",
                url: "https://github.com/PowerShell/PowerShell/releases/download/v7.7.1/PowerShell-7.7.1-win-x64.zip",
                sha256: "8f4c3878c8da9a5a599c23294fd585ab3c4269a4ec140cf18b7904cdca132a48",
                root: None,
            },
            Archive {
                arch: "aarch64",
                name: "PowerShell-7.7.1-win-arm64.zip",
                url: "https://github.com/PowerShell/PowerShell/releases/download/v7.7.1/PowerShell-7.7.1-win-arm64.zip",
                sha256: "b0717912547d5ec7c1cf02ab61543fe1034ac6d1e91a4bba96d317cab5b9fe42",
                root: None,
            },
        ],
    }),
    folders: |_, tools| folder(&tools.powershell),
    first_on_path: |tools| tools.powershell.as_ref(),
    // The shell says what it is itself: `pwsh --version` answers in Windows PowerShell too.
    version_command: "'PowerShell ' + $PSVersionTable.PSVersion",
    before_version: "PowerShell ",
    version_fails: false,
    help: "winget install --id Microsoft.PowerShell -e --source winget --installer-type wix",
};

/// The machine's own is on `PATH` already, and stays the one used whatever its version: work may
/// need that one. Only the one Proofkin brought, where the machine has none, goes first there.
pub static NODE: Tool = Tool {
    name: "Node.js",
    needed_for: NeededFor::NodeWork,
    windows_only: false,
    oldest: Some([18, 0, 0]),
    found_by: FoundBy::Path(NODE_NAMES),
    brought: Some(Brought {
        name: "node",
        version: "26.15.1",
        program: "node.exe",
        archives: [
            Archive {
                arch: "x86_64",
                name: "node-v26.15.1-win-x64.zip",
                url: "https://nodejs.org/dist/v26.15.1/node-v26.15.1-win-x64.zip",
                sha256: "d2547f11d5f9b9d227c73ae32ce7c47ea9acfdf1fe77421268909c5e0c37de1e",
                root: Some("node-v26.15.1-win-x64"),
            },
            Archive {
                arch: "aarch64",
                name: "node-v26.15.1-win-arm64.zip",
                url: "https://nodejs.org/dist/v26.15.1/node-v26.15.1-win-arm64.zip",
                sha256: "41319cc1ed09ff2ec785fcc23343867d03e9479c5ebed3546a7fa50fb220729a",
                root: Some("node-v26.15.1-win-arm64"),
            },
        ],
    }),
    folders: |_, tools| folder(&tools.node),
    first_on_path: |tools| tools.node.as_ref().filter(|node| node.brought),
    version_command: "node --version",
    before_version: "v",
    version_fails: false,
    help: "install Node.js 18 or later (https://nodejs.org)",
};

/// Only a Windows worker needs the row: the sandboxes elsewhere run the system's own. The one in a
/// user's folders, the Microsoft Store's shortcut among them, can't start in the sandbox, so none
/// of `PATH` counts.
pub static PYTHON: Tool = Tool {
    name: "Python",
    needed_for: NeededFor::PythonWork,
    windows_only: true,
    oldest: Some([3, 11, 0]),
    found_by: FoundBy::ProgramFiles {
        folder: "",
        named: "python3",
        program: "python.exe",
    },
    brought: Some(Brought {
        name: "python",
        version: "3.13.18",
        program: "python.exe",
        archives: [
            Archive {
                arch: "x86_64",
                name: "cpython-3.13.18+20261215-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
                url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.13.18%2B20261215-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
                sha256: "8eeb270d51cc9cd544cb6c314719f170b251859b61016ec7915494d016ef5932",
                root: Some("python"),
            },
            Archive {
                arch: "aarch64",
                name: "cpython-3.13.18+20261215-aarch64-pc-windows-msvc-install_only_stripped.tar.gz",
                url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.13.18%2B20261215-aarch64-pc-windows-msvc-install_only_stripped.tar.gz",
                sha256: "5c4f730b340221d5513ca9f6490d85e987b7ea295287534bd03a5b4712e0b6db",
                root: Some("python"),
            },
        ],
    }),
    // A credential store may have come since they were found.
    folders: |_, tools| {
        let python = tools.python.iter().map(|tool| &tool.folder);
        let python = python.filter(|folder| !has_credentials(folder));
        let python3 = tools.python3.iter();
        let python3 = python3.filter(|folder| !python3_has_credentials(folder));
        python.chain(python3).cloned().collect()
    },
    first_on_path: |tools| tools.python.as_ref(),
    // `python --version` answers without the standard library, which every script needs.
    version_command: "python -c \"import sys; print('Python', sys.version)\"",
    before_version: "Python ",
    version_fails: false,
    help: "install Python 3.11 or later for all users (https://www.python.org/downloads/windows/)",
};

/// The Copilot CLI's own grants cover it.
pub static GIT: Tool = Tool {
    name: "Git",
    needed_for: NeededFor::AllWork,
    windows_only: false,
    oldest: None,
    found_by: FoundBy::Path(GIT_NAMES),
    brought: None,
    folders: |_, _| Vec::new(),
    first_on_path: |_| None,
    version_command: "git --version",
    before_version: "git version ",
    version_fails: false,
    help: "install Git (https://git-scm.com)",
};

pub static RUST: Tool = Tool {
    name: "Rust",
    needed_for: NeededFor::RustWork,
    windows_only: false,
    oldest: None,
    found_by: FoundBy::RustHomes,
    brought: None,
    folders: |rust, _| rust.own_paths(),
    first_on_path: |_| None,
    version_command: "rustc --version",
    before_version: "rustc ",
    version_fails: false,
    help: "install Rust with rustup (https://rustup.rs)",
};

/// Its environment names the Windows SDK's folders too, so its grants hold them.
pub static MSVC: Tool = Tool {
    name: "MSVC",
    needed_for: NeededFor::RustWork,
    windows_only: true,
    oldest: None,
    found_by: FoundBy::Msvc,
    brought: None,
    folders: |_, tools| tools.msvc_folders.clone(),
    first_on_path: |_| None,
    // Without a file to link it says its version and fails.
    version_command: "link",
    before_version: "Microsoft (R) Incremental Linker Version ",
    version_fails: true,
    help: "install Visual Studio Build Tools with the C++ workload (Desktop development with C++)",
};

pub static WINDOWS_SDK: Tool = Tool {
    name: "Windows SDK",
    needed_for: NeededFor::RustWork,
    windows_only: true,
    oldest: None,
    found_by: FoundBy::Msvc,
    brought: None,
    folders: |_, tools| {
        let folders = tools.msvc_folders.iter();
        folders.filter(|folder| in_sdk(folder)).cloned().collect()
    },
    first_on_path: |_| None,
    // `rc /?` would name a path, which the shell check refuses.
    version_command: "rc -?",
    before_version: "Microsoft (R) Windows (R) Resource Compiler Version ",
    version_fails: false,
    help: "install a Windows SDK with Visual Studio's installer",
};

/// Whether `folder` is one of the Windows SDK's.
pub(super) fn in_sdk(folder: &Path) -> bool {
    in_folder_named(folder, |name| name == "windows kits")
}

fn folder(found: &Option<FoundTool>) -> Vec<PathBuf> {
    found.iter().map(|tool| tool.folder.clone()).collect()
}

/// The folders each row of [`TOOLS`] has the sandbox read and run, before any is refused.
pub(super) fn folders(rust: &RustToolchain, tools: &BuildTools) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for folder in TOOLS.iter().flat_map(|tool| (tool.folders)(rust, tools)) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// A tool found ([`Tool::search`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundTool {
    /// Its own folder, links followed.
    pub folder: PathBuf,
    pub version: Version,
    /// Whether it is Proofkin's copy, not the machine's.
    pub brought: bool,
}

/// What a check in the sandbox last saw of a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Started,
    NotStarted,
    /// It didn't answer, at this time, while other tools did.
    Hung(Instant),
}

/// How long a program that hung comes after the others: a busy machine may have been why.
const HANG_COUNTS: Duration = Duration::from_secs(60 * 60);

/// What checks saw of the machine's own programs, and of Proofkin's copies, each with when it
/// last changed: of another one in its place they say nothing. One line for each program.
static STARTS: Mutex<Vec<(Changed, Start)>> = Mutex::new(Vec::new());

/// Counts the machine's own programs that [`Tool::note_start`] found not to start, and
/// [`Tool::note_hung`] to hang.
static OWN_NOT_STARTED: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::Sender::new(0));

/// Changes each time one of the machine's own programs turns out not to start in the sandbox, or
/// to hang there, so that Proofkin's copy has to take its place.
pub(crate) fn own_not_started() -> watch::Receiver<u64> {
    OWN_NOT_STARTED.subscribe()
}

/// A program, with when it last changed.
type Changed = (PathBuf, Option<SystemTime>);

fn with_change(program: PathBuf) -> Changed {
    let changed = std::fs::metadata(&program).and_then(|meta| meta.modified());
    (program, changed.ok())
}

/// A tool that a check asks, with its program as it was before: what the check sees is of that
/// one.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub(crate) found: FoundTool,
    program: Option<Changed>,
}

/// The folder in [`python3_for`]'s that has the `python3`, which goes on `PATH`.
pub(super) const PYTHON3_ON_PATH: &str = "Scripts";

/// The folder with the `python3` that runs `python` in a model's shell, in the first of `places`
/// that takes it: Python for Windows has only a `python.exe`, and the next `python3` on `PATH` is
/// the Microsoft Store's shortcut. None when `python` has its own, the same program.
pub(super) fn python3_for(
    python: &FoundTool,
    places: &[&Path],
) -> std::io::Result<Option<PathBuf>> {
    let own = |name| python.folder.join(name);
    if same_program(&own("python3.exe"), &own("python.exe")) {
        return Ok(None);
    }
    let mut failed = None;
    for tools in places {
        match python3_in(python, tools) {
            Ok(folder) => return Ok(Some(folder)),
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    failed.map_or(Ok(None), Err)
}

/// Whether `one` and `other` are one file, or two in one folder with the same in them: a Python
/// runs with what is beside it, so a copy elsewhere is another.
fn same_program(one: &Path, other: &Path) -> bool {
    let real = |program: &Path| std::fs::canonicalize(program).ok();
    let size = |program: &Path| std::fs::metadata(program).ok().map(|meta| meta.len());
    let (Some(one), Some(other)) = (real(one), real(other)) else {
        return false;
    };
    let same =
        || std::fs::read(&one).is_ok_and(|one| std::fs::read(&other).is_ok_and(|o| o == one));
    one == other || (one.parent() == other.parent() && size(&one) == size(&other) && same())
}

/// A file for a folder of [`python3_for`]: whether it goes in [`PYTHON3_ON_PATH`] or beside that,
/// its name, and what it holds.
type Python3File = (bool, &'static str, Vec<u8>);

/// [`python3_for`]'s folder in `tools`, made if it isn't there. Its name goes by what its files
/// hold, so that one that a running shell uses never changes. Not one with a credential store
/// ([`has_credentials`]), which the sandbox would read too.
fn python3_in(python: &FoundTool, tools: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(tools)?;
    let files = match venv_launcher(python) {
        Some(files) => files,
        None => python3_scripts(python, tools)?,
    };
    let mut said = Vec::new();
    for (_, name, holds) in &files {
        said.extend_from_slice(format!("{name} {}\n", holds.len()).as_bytes());
        said.extend_from_slice(holds);
    }
    let key = &crate::evidence::sha256_hex(&said)[..16];
    // One at a time, so that nothing is made where a link leads.
    let real_folder = |folder: PathBuf| {
        let made = std::fs::create_dir(&folder);
        match std::fs::symlink_metadata(&folder) {
            Ok(meta) if meta.is_dir() => Ok(folder),
            Ok(_) => {
                let text = format!("{} is a link or a file", folder.display());
                Err(std::io::Error::new(ErrorKind::AlreadyExists, text))
            }
            Err(error) => Err(made.err().unwrap_or(error)),
        }
    };
    let folder = real_folder(real_folder(tools.join("python3"))?.join(key))?;
    let on_path = real_folder(folder.join(PYTHON3_ON_PATH))?;
    if python3_has_credentials(&folder) {
        let text = format!("{} has a credential store", folder.display());
        return Err(std::io::Error::new(ErrorKind::InvalidInput, text));
    }
    for (is_on_path, name, holds) in files {
        let within = if is_on_path { &on_path } else { &folder };
        put_file(within, name, &holds)?;
    }
    let real = without_verbatim(std::fs::canonicalize(&folder)?);
    if !nameable_folder(&real) {
        let text = format!("a sandbox can't name {}", real.display());
        return Err(std::io::Error::new(ErrorKind::InvalidInput, text));
    }
    Ok(real)
}

/// Whether `folder`, one of [`python3_for`], has a credential store ([`has_credentials`]).
fn python3_has_credentials(folder: &Path) -> bool {
    has_credentials(folder) || has_credentials(&folder.join(PYTHON3_ON_PATH))
}

/// Has the file `name` in `folder` hold `holds`, and be no link.
fn put_file(folder: &Path, name: &str, holds: &[u8]) -> std::io::Result<()> {
    let file = folder.join(name);
    let there = || {
        std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
            && std::fs::read(&file).is_ok_and(|there| there == holds)
    };
    if there() {
        return Ok(());
    }
    // Another agent of this machine may write it too.
    let new = folder.join(format!(".new-{}", uuid::Uuid::new_v4()));
    let written = std::fs::write(&new, holds).and_then(|()| std::fs::rename(&new, &file));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&new);
        if !there() {
            return Err(error);
        }
    }
    Ok(())
}

/// The `python3` of a virtual environment of `python`, which its own `venv` module makes of the
/// same two files: a signed program that passes every argument on as it is, and a file that names
/// `python`'s folder, in UTF-8. None when `python` came without that module, or a link leads to
/// them from outside `python`'s folder: that program is another's.
fn venv_launcher(python: &FoundTool) -> Option<Vec<Python3File>> {
    let programs = python.folder.join("Lib/venv/scripts/nt");
    let own = std::fs::canonicalize(&python.folder).ok()?;
    let read = |name: &&str| {
        let real = std::fs::canonicalize(programs.join(name)).ok()?;
        is_within(&real, &own).then(|| std::fs::read(&real).ok())?
    };
    // Python 3.13 gave it a name of its own.
    let launcher = ["venvlauncher.exe", "python.exe"].iter().find_map(read)?;
    let home = python.folder.to_str()?;
    let says = format!("home = {home}\r\ninclude-system-site-packages = true\r\n");
    Some(vec![
        (false, "pyvenv.cfg", says.into_bytes()),
        (true, "python3.exe", launcher),
    ])
}

/// The `python3` of a `python` without [`venv_launcher`], in `tools`: scripts. PowerShell takes
/// the `.ps1`, which passes on arguments of several lines and lists (`a,b`) too (but no bare
/// `--`, which PowerShell keeps from a script), and other programs the `.cmd`.
fn python3_scripts(python: &FoundTool, tools: &Path) -> std::io::Result<Vec<Python3File>> {
    let program = python.folder.join("python.exe");
    let copies = without_verbatim(std::fs::canonicalize(tools)?).join("python");
    let in_tools = python.folder.parent() == Some(&*copies);
    // What both scripts hold as it is.
    let plain = |c: char| c.is_ascii_alphanumeric() || " .:/\\-_()~".contains(c);
    let text = program.to_string_lossy().into_owned();
    let (in_cmd, in_ps1) = if text.chars().all(plain) {
        (text.clone(), text.clone())
    } else if let (true, Some(version)) = (in_tools, python.folder.file_name()) {
        // Proofkin's copy, in the folder of a user named Zoë, say, is named from the scripts' own,
        // for which cmd takes the current one when a script's name is in quotes.
        let inside = format!("..\\..\\..\\python\\{}\\python.exe", version.display());
        (format!("%~dp0{inside}"), format!("$PSScriptRoot\\{inside}"))
    } else {
        let text = format!("{text} can't be named in a script");
        return Err(std::io::Error::new(ErrorKind::InvalidInput, text));
    };
    let cmd = format!("@\"{in_cmd}\" %*\r\n");
    let ps1 = format!(
        "$a = foreach ($b in $args) {{ \
         if ($b -is [array]) {{ $b -join ',' }} else {{ $b }} }}\r\n\
         if ($MyInvocation.ExpectingInput) {{ $input | & \"{in_ps1}\" $a }} \
         else {{ & \"{in_ps1}\" $a }}\r\nexit $LASTEXITCODE\r\n"
    );
    Ok(vec![
        (true, "python3.cmd", cmd.into_bytes()),
        (true, "python3.ps1", ps1.into_bytes()),
    ])
}

/// What a Windows worker lacks when its report says so ([`no_powershell`]), after its name.
pub(crate) const NO_POWERSHELL: &str = "has no PowerShell 7 that starts in the sandbox";

/// Why a Windows worker reports no PowerShell 7 for its models' shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoPowershell {
    /// The machine has none that will do.
    Missing,
    /// Proofkin is bringing it there.
    Bringing,
    /// What its report says, such as a sandbox that doesn't start.
    Other,
}

impl NoPowershell {
    /// What its owner does about it. Never in the words of the report, which are a peer's.
    pub(crate) fn help(self) -> String {
        match self {
            Self::Missing => format!("run `{}` on it", POWERSHELL.help),
            Self::Bringing => "Proofkin is bringing it there".to_owned(),
            Self::Other => "its tools on the Peers page say what helps".to_owned(),
        }
    }
}

/// Why `reports`, an agent's, have no PowerShell 7 for its models' shell. None when they have one
/// or don't say, as when the machine has one that the check got no answer of in the sandbox
/// ([`ToolReport::unchecked`]).
pub(crate) fn no_powershell(reports: Option<&[ToolReport]>) -> Option<NoPowershell> {
    let mut lines = reports.into_iter().flatten();
    let missing = lines.find(|tool| tool.name == POWERSHELL.name && !tool.ok && !tool.unchecked)?;
    Some(if missing.bringing {
        NoPowershell::Bringing
    } else if missing.help.as_deref() == Some(POWERSHELL.help) {
        NoPowershell::Missing
    } else {
        NoPowershell::Other
    })
}

/// What an agent that withholds its machine's readings still says of its tools' `reports`:
/// whether it has the PowerShell 7 its models' shell needs, whether that is on its way, and what
/// helps. No version, reason or size.
pub(crate) fn powershell_only(reports: Vec<ToolReport>) -> Option<Vec<ToolReport>> {
    let mut lines = reports.into_iter();
    let line = lines.find(|tool| tool.name == POWERSHELL.name)?;
    Some(vec![ToolReport {
        name: line.name,
        ok: line.ok,
        bringing: line.bringing,
        help: line.help,
        unchecked: line.unchecked,
        ..ToolReport::default()
    }])
}

/// Whether `search` finds the PowerShell 7 a model's shell on Windows needs, beside the sandbox:
/// without one there is none in it either. With the Python to use there, if there is one, so that
/// another one in its place is seen. It says nothing elsewhere.
pub fn look(search: &Search) -> Option<Vec<ToolReport>> {
    if !search.windows {
        return None;
    }
    let line = |tool: &Tool, found: &FoundTool| ToolReport {
        name: tool.name.to_owned(),
        ok: true,
        version: Some(found.version.map(|number| number.to_string()).join(".")),
        brought: found.brought,
        ..ToolReport::default()
    };
    let powershell = match POWERSHELL.search(search) {
        Some(found) => line(&POWERSHELL, &found),
        None => ToolReport {
            name: POWERSHELL.name.to_owned(),
            why: Some("not found".to_owned()),
            help: Some(POWERSHELL.help.to_owned()),
            ..ToolReport::default()
        },
    };
    let python = PYTHON.search(search).map(|found| ToolReport {
        program: PYTHON.identity(&found),
        ..line(&PYTHON, &found)
    });
    Some([powershell].into_iter().chain(python).collect())
}

/// Where to search for tools.
#[derive(Clone)]
pub struct Search<'a> {
    pub windows: bool,
    /// Where Windows installs programs for all users.
    pub program_files: Option<PathBuf>,
    pub path: Option<OsString>,
    /// Where Proofkin's copies are ([`tools_folder`]).
    pub tools: Option<PathBuf>,
    /// Where the `python3` of a model's shell goes when that folder can't be written to.
    pub user_tools: Option<PathBuf>,
    /// What a program says of its version, if it answers.
    pub version: &'a (dyn Fn(&Path) -> Option<String> + Sync),
    /// The program a version manager's script `node.cmd` really runs, if it says.
    pub behind: &'a (dyn Fn(&Path) -> Option<PathBuf> + Sync),
}

impl Search<'static> {
    /// This machine, as this process sees it.
    pub fn here() -> Self {
        Self {
            windows: cfg!(windows),
            program_files: std::env::var_os("ProgramFiles").map(PathBuf::from),
            path: std::env::var_os("PATH"),
            tools: tools_folder(),
            user_tools: std::env::var_os("LOCALAPPDATA")
                .map(|local| PathBuf::from(local).join("proofkin").join("tools")),
            version: &installed_version,
            behind: &node_behind,
        }
    }
}

/// Where Proofkin's copies of tools are: `tools`, beside the installed program.
pub fn tools_folder() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("tools"))
}

/// A program that may do, the file it is, and that one's folder, links followed.
struct Candidate {
    program: PathBuf,
    real: PathBuf,
    folder: PathBuf,
}

impl Candidate {
    fn new(program: PathBuf) -> Option<Self> {
        let real = without_verbatim(std::fs::canonicalize(&program).ok()?);
        let folder = real.parent()?.to_path_buf();
        (folder.parent().is_some() && nameable_folder(&folder)).then_some(Self {
            program,
            real,
            folder,
        })
    }
}

impl Tool {
    /// The tool to use: the machine's, else, on Windows, Proofkin's copy. Of those installed for
    /// all users that is the newest that will do and that no check found not to start in the
    /// sandbox ([`Self::note_start`]); the one on `PATH` is what a command runs, so it
    /// is used whatever its version. One that hung in a check ([`Self::note_hung`]) comes after
    /// Proofkin's copy. None for the tools [`RustToolchain`] and [`super::FoundLinker`] find.
    pub fn search(&self, search: &Search) -> Option<FoundTool> {
        self.in_order(search).into_iter().next()
    }

    /// The tool a model's shell gets: as [`Self::search`], but one that no check saw yet doesn't
    /// take the place of one that started in the sandbox. Before any check it is the same one.
    pub(super) fn proven(&self, search: &Search) -> Option<FoundTool> {
        let mut found = self.in_order(search);
        let started = |found: &FoundTool| self.start_of(found) == Some(Start::Started);
        let first = found.iter().position(started).unwrap_or(0);
        (first < found.len()).then(|| found.swap_remove(first))
    }

    /// Each one that will do, in the order to use them.
    fn in_order(&self, search: &Search) -> Vec<FoundTool> {
        if self.windows_only && !search.windows {
            return Vec::new();
        }
        let candidates = match self.found_by {
            FoundBy::ProgramFiles {
                folder,
                named,
                program,
            } => search
                .program_files
                .as_deref()
                .map(|root| for_all_users(root, folder, named, program))
                .unwrap_or_default(),
            FoundBy::Path(names) => search
                .path
                .as_deref()
                .and_then(|path| on_path(path, names))
                .and_then(|program| {
                    // The sandbox needs the folder of the one it runs, not the script's.
                    let script = program.extension().is_some_and(|ext| ext == "cmd");
                    Candidate::new(if script {
                        (search.behind)(&program)?
                    } else {
                        program
                    })
                })
                .into_iter()
                .collect(),
            FoundBy::RustHomes | FoundBy::Msvc => return Vec::new(),
        };
        let any = matches!(self.found_by, FoundBy::Path(_));
        let mut found: Vec<_> = candidates
            .into_iter()
            .filter_map(|found| {
                let said = (search.version)(&found.program)?;
                let version = version_in(&said)?;
                let will_do = self.will_do(version) && !self.is_preview(&said);
                let found = FoundTool {
                    folder: found.folder,
                    version,
                    brought: false,
                };
                (any || (will_do && self.starts(&found))).then_some(found)
            })
            .collect();
        found.sort_by_key(|found| std::cmp::Reverse(found.version));
        found.extend(self.brought_copy(search));
        found.sort_by_key(|found| match self.start_of(found) {
            Some(Start::Started) | None => 0,
            Some(Start::Hung(_)) => 1,
            Some(Start::NotStarted) => 2,
        });
        found
    }

    /// The program of `found`.
    fn program_of(&self, found: &FoundTool) -> Option<PathBuf> {
        let program = match self.found_by {
            FoundBy::ProgramFiles { program, .. } => program,
            _ => self.brought.as_ref()?.program,
        };
        Some(found.folder.join(program))
    }

    /// Which program `found` is, and when it changed, as a number that says neither.
    fn identity(&self, found: &FoundTool) -> Option<u64> {
        let mut hasher = DefaultHasher::new();
        with_change(self.program_of(found)?).hash(&mut hasher);
        Some(hasher.finish())
    }

    /// What the last check in the sandbox saw of `found`, if that still counts.
    fn start_of(&self, found: &FoundTool) -> Option<Start> {
        let program = with_change(self.program_of(found)?);
        let starts = STARTS.lock().unwrap();
        let (_, start) = starts.iter().find(|(known, _)| *known == program)?;
        Some(*start).filter(|start| match start {
            Start::Hung(at) => at.elapsed() < HANG_COUNTS,
            Start::Started | Start::NotStarted => true,
        })
    }

    /// Whether no check in the sandbox found that `found` doesn't start there.
    pub(crate) fn starts(&self, found: &FoundTool) -> bool {
        self.start_of(found) != Some(Start::NotStarted)
    }

    /// Whether `found` hung in the last check in the sandbox ([`Self::note_hung`]).
    pub(crate) fn hung(&self, found: &FoundTool) -> bool {
        matches!(self.start_of(found), Some(Start::Hung(_)))
    }

    /// Whether `found` is the machine's own Python, the one tool whose start is noted, and no check
    /// saw it start in the sandbox: Proofkin's copy may have to take its place.
    pub(crate) fn may_not_start(&self, found: &FoundTool) -> bool {
        let is_noted = self.name == PYTHON.name && !found.brought;
        is_noted && self.start_of(found) != Some(Start::Started)
    }

    /// Whether the machine's own `found` hung in the last check in the sandbox, and no copy of
    /// Proofkin's is there to come before it.
    pub(crate) fn needs_copy(&self, found: &FoundTool, search: &Search) -> bool {
        !found.brought && self.hung(found) && self.brought_copy(search).is_none()
    }

    /// `found`, for a check to ask now.
    pub(crate) fn asked(&self, found: &FoundTool) -> Asked {
        Asked {
            found: found.clone(),
            program: self.program_of(found).map(with_change),
        }
    }

    /// Whether the program of `asked` changed since, or another took its place.
    pub(crate) fn replaced(&self, asked: &Asked) -> bool {
        self.asked(&asked.found).program != asked.program
    }

    /// Keeps whether a check in the sandbox found that `asked` `starts` there.
    pub(crate) fn note_start(&self, asked: &Asked, starts: bool) {
        let start = if starts {
            Start::Started
        } else {
            Start::NotStarted
        };
        if self.note(asked, start) && !starts && !asked.found.brought {
            OWN_NOT_STARTED.send_modify(|count| *count += 1);
        }
    }

    /// Keeps that `asked` gave no answer in the sandbox where other tools did: others come before
    /// it for [`HANG_COUNTS`].
    pub(crate) fn note_hung(&self, asked: &Asked) {
        let hung_before = self.hung(&asked.found);
        self.note(asked, Start::Hung(Instant::now()));
        if !hung_before && !asked.found.brought {
            OWN_NOT_STARTED.send_modify(|count| *count += 1);
        }
    }

    /// Keeps `start` for `asked`, as its program was then. Returns whether that is new.
    fn note(&self, asked: &Asked, start: Start) -> bool {
        let Some(program) = asked.program.clone() else {
            return false;
        };
        let line = (program, start);
        let mut starts = STARTS.lock().unwrap();
        let known = starts.contains(&line);
        starts.retain(|((path, _), _)| *path != line.0.0);
        starts.push(line);
        !known
    }

    pub fn will_do(&self, version: Version) -> bool {
        self.oldest.is_none_or(|oldest| version >= oldest)
    }

    /// Whether what it `said` is the version of a preview, which never counts for a tool that is
    /// installed for all users, whatever its folder is named: `7.8.0-rc.1`, `3.14.0rc1`.
    pub(crate) fn is_preview(&self, said: &str) -> bool {
        matches!(self.found_by, FoundBy::ProgramFiles { .. })
            && version_word(said)
                .and_then(|word| word.split('+').next())
                .is_some_and(|version| {
                    version.contains(|c: char| c == '-' || c.is_ascii_alphabetic())
                })
    }

    /// `found`, a copy Proofkin brought, held for use, so that no agent removes it meanwhile.
    /// None when one is removing it, or did.
    pub(super) fn hold(&self, found: &FoundTool) -> std::io::Result<Option<InUse>> {
        let version = found.folder.file_name().and_then(OsStr::to_str);
        let tools = found.folder.parent().and_then(Path::parent);
        let (Some(brought), Some(version), Some(tools)) = (&self.brought, version, tools) else {
            return Ok(None);
        };
        brought_tools::hold(brought.name, version, tools)
    }

    /// Proofkin's copy: of the version this release names, else, until that one is there, the
    /// newest that will do of those other releases brought.
    fn brought_copy(&self, search: &Search) -> Option<FoundTool> {
        let brought = self.brought.as_ref().filter(|_| search.windows)?;
        let tools = search.tools.as_deref()?;
        let copy = |version: &str| brought_version(brought, version, tools);
        copy(brought.version).or_else(|| {
            std::fs::read_dir(tools.join(brought.name))
                .ok()?
                .flatten()
                .filter_map(|entry| copy(entry.file_name().to_str()?))
                .filter(|found| self.will_do(found.version))
                .max_by_key(|found| found.version)
        })
    }
}

/// The copy of `brought` in `version` that Proofkin brought to `tools`: never a link in its place,
/// or in its program's, which could have the sandbox read and run another folder, nor one with a
/// credential store at its top ([`has_credentials`]).
fn brought_version(brought: &Brought, version: &str, tools: &Path) -> Option<FoundTool> {
    if !version.starts_with(|first: char| first.is_ascii_digit())
        || !brought_tools::is_there(brought.name, version, tools)
    {
        return None;
    }
    let folder = tools.join(brought.name).join(version);
    let program = std::fs::symlink_metadata(folder.join(brought.program));
    if !program.is_ok_and(|program| program.is_file()) || has_credentials(&folder) {
        return None;
    }
    let folder = without_verbatim(std::fs::canonicalize(&folder).ok()?);
    nameable_folder(&folder).then_some(FoundTool {
        folder,
        version: version_in(version)?,
        brought: true,
    })
}

/// Each release of a tool installed for all users: `program` in a folder of `folder` in
/// `program_files` whose name starts with `named`. Not a preview, nor a link that leads out of
/// Program Files, to all of it, to a Microsoft Store install or to a program of another name. With
/// `named`, a link has to lead to another such folder: others may hold more than the tool. Nor
/// then one with a credential store at its top ([`has_credentials`]).
fn for_all_users(program_files: &Path, folder: &str, named: &str, program: &str) -> Vec<Candidate> {
    let real = |path: &Path| std::fs::canonicalize(path).map(without_verbatim);
    let installs = program_files.join(folder);
    let (Ok(root), Ok(real_installs)) = (real(program_files), real(&installs)) else {
        return Vec::new();
    };
    let fits = |name: &OsStr| {
        let name = name.to_string_lossy().to_lowercase();
        name.starts_with(named) && !name.contains("preview")
    };
    std::fs::read_dir(installs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| fits(&entry.file_name()))
        .filter_map(|entry| Candidate::new(entry.path().join(program)))
        .filter(|found| {
            let is_install = || {
                found.folder.parent() == Some(&*real_installs)
                    && found.folder.file_name().is_some_and(fits)
            };
            is_within(&found.folder, &root)
                && !is_within(&root, &found.folder)
                && !in_folder_named(&found.folder, |name| name == "windowsapps")
                && (named.is_empty() || (is_install() && !has_credentials(&found.folder)))
                && real(&found.folder.join(program)).is_ok_and(|named| named == found.real)
        })
        .collect()
}

/// Whether `folder` has one of a home folder's credential stores at its top, or a link there.
pub(crate) fn has_credentials(folder: &Path) -> bool {
    let there = |name: &&str| std::fs::symlink_metadata(folder.join(name)).is_ok();
    super::HOME_SECRETS.iter().any(there)
}

/// The first program on `path` with one of `names`, the earlier name first in a folder. Not one
/// in a relative folder, which is another wherever the agent starts: a shared one, say, where
/// a step could put a program for the agent to run outside the sandbox.
fn on_path(path: &OsStr, names: &[&str]) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|program| program.is_file())
}

/// How long a program may take to say its version and close its output.
const VERSION_LIMIT: Duration = Duration::from_secs(10);

/// What programs said of their versions, by their files and when those changed: each session's
/// sandbox needs them again. One that said none is asked again.
static VERSIONS: Mutex<Option<HashMap<(PathBuf, SystemTime), String>>> = Mutex::new(None);

/// What `program --version` says, asked once for each file.
fn installed_version(program: &Path) -> Option<String> {
    let real = std::fs::canonicalize(program).ok()?;
    let changed = real.metadata().ok()?.modified().ok()?;
    let key = (real, changed);
    let known = |versions: &Option<HashMap<_, String>>| versions.as_ref()?.get(&key).cloned();
    if let Some(version) = known(&VERSIONS.lock().unwrap()) {
        return Some(version);
    }
    let said = answer(program, &["--version"], VERSION_LIMIT)?;
    version_in(&said)?;
    VERSIONS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(key, said.clone());
    Some(said)
}

/// The Node.js that `script`, a version manager's `node.cmd`, really runs. It is asked each time:
/// another version may be set without a change of the script.
fn node_behind(script: &Path) -> Option<PathBuf> {
    let said = answer(script, &["-p", "process.execPath"], VERSION_LIMIT)?;
    let real = PathBuf::from(said.trim());
    (real.is_absolute() && real.is_file()).then_some(real)
}

/// The most of a program's answer that is read.
const MAX_ANSWER: u64 = 64 * 1024;

/// What `program` prints with `args`, if it succeeds. None when it hasn't ended within `limit`
/// with its output closed, which a process it started may hold open. All of them end either way.
fn answer(program: &Path, args: &[&str], limit: Duration) -> Option<String> {
    let asked = async {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut tree = Tree::spawn(&mut command).ok()?;
        let mut out = tree.child().stdout.take()?.take(MAX_ANSWER);
        let mut said = Vec::new();
        out.read_to_end(&mut said).await.ok()?;
        let ended = tree.wait().await.ok()?;
        let said = String::from_utf8_lossy(&said).into_owned();
        ended.success().then_some(said)
    };
    // The caller's thread may be a Tokio runtime's, which can't block on another one.
    let ask = || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().ok()?;
        let said = runtime.block_on(async { tokio::time::timeout(limit, asked).await });
        // A read that nothing ends isn't waited for.
        runtime.shutdown_background();
        said.ok()?
    };
    std::thread::scope(|scope| scope.spawn(ask).join().ok()?)
}

fn version_word(said: &str) -> Option<&str> {
    said.split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
}

/// The version in `PowerShell 7.7.1`, `v26.15.1` or `git version 2.47.1.windows.1`.
pub(crate) fn version_in(said: &str) -> Option<Version> {
    let mut numbers = version_word(said)?
        .split(['.', '-', '+'])
        .map_while(|part| part.parse().ok());
    Some([
        numbers.next()?,
        numbers.next().unwrap_or(0),
        numbers.next().unwrap_or(0),
    ])
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// `tool`, whose archive for this machine is at `url`, with the tool in its folder `root`.
    pub(crate) fn brought_from(
        tool: &Tool,
        url: &'static str,
        sha256: &'static str,
        root: Option<&'static str>,
    ) -> &'static Tool {
        let brought = tool.brought.unwrap();
        let archives = brought.archives.map(|archive| Archive {
            arch: std::env::consts::ARCH,
            url,
            sha256,
            root,
            ..archive
        });
        Box::leak(Box::new(Tool {
            brought: Some(Brought {
                archives,
                ..brought
            }),
            ..*tool
        }))
    }

    /// A machine whose programs' files hold what they say their version is.
    pub(crate) struct FakeMachine {
        pub root: tempfile::TempDir,
        pub path: Vec<PathBuf>,
    }

    impl FakeMachine {
        pub(crate) fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("Program Files")).unwrap();
            Self {
                root,
                path: Vec::new(),
            }
        }

        /// The folder `at`, links followed.
        pub(crate) fn folder(&self, at: &str) -> PathBuf {
            let real = self.root.path().join(at).canonicalize().unwrap();
            without_verbatim(real)
        }

        pub(crate) fn install(&self, at: &str, program: &str, says: &str) -> PathBuf {
            std::fs::create_dir_all(self.root.path().join(at)).unwrap();
            let folder = self.folder(at);
            std::fs::write(folder.join(program), says).unwrap();
            folder
        }

        /// Puts a Node.js in the folder `at`, on `PATH`.
        pub(crate) fn node_on_path(&mut self, at: &str, says: &str) -> PathBuf {
            let program = format!("node{}", std::env::consts::EXE_SUFFIX);
            let folder = self.install(at, &program, says);
            self.path.push(folder.clone());
            folder
        }

        /// Proofkin's copy of `tool`.
        pub(crate) fn bring(&self, tool: &Tool) -> PathBuf {
            self.bring_version(tool, tool.brought.unwrap().version)
        }

        /// The copy of `tool` that a release naming `version` brought.
        pub(crate) fn bring_version(&self, tool: &Tool, version: &str) -> PathBuf {
            let brought = tool.brought.unwrap();
            let at = format!("proofkin/tools/{}/{version}", brought.name);
            let folder = self.install(&at, brought.program, "");
            std::fs::write(folder.with_file_name(format!("{version}.lock")), "").unwrap();
            folder
        }

        pub(crate) fn search(&self, windows: bool) -> Search<'static> {
            let root = without_verbatim(self.root.path().canonicalize().unwrap());
            Search {
                windows,
                program_files: Some(self.folder("Program Files")),
                path: Some(std::env::join_paths(&self.path).unwrap()),
                tools: Some(root.join("proofkin").join("tools")),
                user_tools: Some(root.join("local").join("tools")),
                version: &|program| std::fs::read_to_string(program).ok(),
                behind: &node_behind,
            }
        }

        fn found(&self, tool: &Tool) -> Option<(PathBuf, Version, bool)> {
            let found = tool.search(&self.search(true))?;
            Some((found.folder, found.version, found.brought))
        }
    }

    /// Issue #4895: a later release's start doesn't remove the copies a Copilot CLI's shell
    /// uses, as long as they are held for it.
    #[tokio::test]
    async fn the_copies_held_for_a_copilot_cli_stay_until_it_lets_them_go() {
        let mut machine = FakeMachine::new();
        let folder = machine.bring(&POWERSHELL);
        machine.node_on_path("nodejs", "v22.1.0");
        let search = machine.search(true);
        let look = move || BuildTools::locate(None, Some(&search));
        let (_, held) = BuildTools::held(look).await.unwrap();
        assert_eq!(held.len(), 1, "the machine's own Node.js needs none");
        let tools = folder.parent().unwrap().parent().unwrap();
        let upgrade = || brought_tools::remove_older("powershell", "999.0.0", tools).unwrap();
        assert!(upgrade().removed.is_empty() && folder.exists());
        drop(held);
        assert_eq!(upgrade().removed.len(), 1);
        assert!(!folder.exists());
    }

    /// The remover has its lock before its folder goes.
    #[tokio::test]
    async fn a_copy_that_is_being_removed_is_never_used_and_another_takes_its_place() {
        let machine = FakeMachine::new();
        let older = machine.bring_version(&POWERSHELL, "7.5.0");
        let going = machine.bring(&POWERSHELL);
        let lock = std::fs::File::options()
            .write(true)
            .open(going.with_file_name("7.7.1.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let search = machine.search(true);
        let find = move || BuildTools::locate(None, Some(&search));
        let (tools, held) = BuildTools::held(find.clone()).await.unwrap();
        assert!(tools.powershell.is_none() && held.is_empty());

        let looks = Arc::new(AtomicUsize::new(0));
        let counted = looks.clone();
        let look = move || {
            if counted.fetch_add(1, Ordering::SeqCst) == 1 {
                std::fs::remove_dir_all(&going).unwrap();
            }
            find()
        };
        let (tools, held) = BuildTools::held(look).await.unwrap();
        assert_eq!(tools.powershell.map(|found| found.folder), Some(older));
        assert_eq!((held.len(), looks.load(Ordering::SeqCst)), (1, 2));
    }

    /// The look asks programs their version, which may take seconds each.
    #[tokio::test]
    async fn the_runtimes_other_tasks_run_while_the_tools_to_hold_are_looked_for() {
        let (tell, told) = std::sync::mpsc::channel();
        let told = Mutex::new(told);
        let look = move || {
            let heard = told.lock().unwrap().recv_timeout(Duration::from_secs(20));
            heard.expect("the runtime's one thread is free for the other task");
            BuildTools::default()
        };
        tokio::spawn(async move { tell.send(()) });
        let (tools, held) = BuildTools::held(look).await.unwrap();
        assert_eq!((tools, held.len()), (BuildTools::default(), 0));
    }

    #[test]
    fn powershell_7_is_the_machines_newest_for_all_users_that_will_do_else_proofkins_copy() {
        let mut machine = FakeMachine::new();
        machine.install(
            "Windows/System32/WindowsPowerShell/v1.0",
            "powershell.exe",
            "5.1.0",
        );
        assert_eq!(
            machine.found(&POWERSHELL),
            None,
            "Windows PowerShell never counts"
        );

        // From the Microsoft Store, for one user, a preview and one that is too old.
        let store = "Program Files/WindowsApps/Microsoft.PowerShell_7.6.0.0_x64__8wekyb3d8bbwe";
        let user = "Users/ann/AppData/Local";
        for (at, says) in [
            (store.to_owned(), "PowerShell 7.6.0"),
            (format!("{user}/Microsoft/WindowsApps"), "PowerShell 7.6.0"),
            (format!("{user}/Microsoft/PowerShell/7"), "PowerShell 7.6.0"),
        ] {
            let folder = machine.install(&at, "pwsh.exe", says);
            machine.path.push(folder);
        }
        for (at, says) in [
            ("7-preview", "7.8.0-preview.1"),
            ("7", "PowerShell 7.8.0-rc.1"),
            ("7.3", "7.3.12"),
        ] {
            machine.install(&format!("Program Files/PowerShell/{at}"), "pwsh.exe", says);
        }
        assert_eq!(machine.found(&POWERSHELL), None);
        let copy = machine.bring(&POWERSHELL);
        assert_eq!(machine.found(&POWERSHELL), Some((copy, [7, 7, 1], true)));

        let seven = machine.install("Program Files/PowerShell/7", "pwsh.exe", "PowerShell 7.4.0");
        assert_eq!(machine.found(&POWERSHELL), Some((seven, [7, 4, 0], false)));
        let newer = machine.install("Program Files/PowerShell/7.10", "pwsh.exe", "7.10.2");
        assert_eq!(machine.found(&POWERSHELL), Some((newer, [7, 10, 2], false)));
        assert_eq!(POWERSHELL.search(&machine.search(false)), None);
    }

    #[test]
    fn a_look_beside_the_sandbox_says_only_whether_the_machine_has_a_powershell_7() {
        let machine = FakeMachine::new();
        let told = |windows: bool| look(&machine.search(windows));
        let missing = ToolReport {
            name: "PowerShell 7".into(),
            why: Some("not found".into()),
            help: Some(POWERSHELL.help.into()),
            ..ToolReport::default()
        };
        assert_eq!(told(true), Some(vec![missing.clone()]));
        assert_eq!(told(false), None, "Linux and macOS need none");
        machine.install("Program Files/PowerShell/7", "pwsh.exe", "PowerShell 7.4.0");
        let there = ToolReport {
            name: "PowerShell 7".into(),
            ok: true,
            version: Some("7.4.0".into()),
            ..ToolReport::default()
        };
        assert_eq!(told(true), Some(vec![there.clone()]));

        // What a boss makes of each line. None says nothing, as an older worker's.
        let why = |line: &ToolReport| no_powershell(Some(std::slice::from_ref(line)));
        assert_eq!(why(&there), None);
        assert_eq!(why(&missing), Some(NoPowershell::Missing));
        let bringing = ToolReport {
            bringing: true,
            ..missing.clone()
        };
        assert_eq!(why(&bringing), Some(NoPowershell::Bringing));
        let no_sandbox = ToolReport {
            help: Some("update the Copilot CLI".into()),
            ..missing
        };
        assert_eq!(why(&no_sandbox), Some(NoPowershell::Other));
        assert_eq!(no_powershell(None), None);
    }

    /// The shell check of a step sees them as it sees a model's commands: one it refused would
    /// never answer, and its tool be MISS everywhere.
    #[test]
    fn the_shell_check_lets_each_tool_say_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = crate::llm::policy::Workspace::new(dir.path()).unwrap();
        for tool in TOOLS {
            let refused = workspace.check_command(tool.version_command);
            assert_eq!(refused, None, "{}", tool.name);
        }
    }

    /// A link in the place of Proofkin's copy, or of its program, isn't the copy it checked, nor
    /// is a folder it didn't make; a link on the way to all of its copies is followed, as the
    /// sandbox needs the folder it leads to.
    #[test]
    fn proofkins_copy_is_never_a_link_and_is_named_by_its_real_folder() {
        use crate::llm::policy::tests::link_dir;
        let machine = FakeMachine::new();
        let copy = machine.bring(&POWERSHELL);
        let elsewhere = machine.install("elsewhere/7.7.1", "pwsh.exe", "");
        std::fs::write(elsewhere.with_file_name("7.7.1.lock"), "").unwrap();
        let tools = copy.parent().unwrap().parent().unwrap().to_path_buf();
        let found = |tools: &Path| {
            let mut search = machine.search(true);
            search.tools = Some(tools.to_path_buf());
            POWERSHELL.search(&search).map(|found| found.folder)
        };
        let linked = machine.root.path().join("linked");
        link_dir(&tools, &linked);
        assert_eq!(found(&linked), Some(copy.clone()));

        let lock = copy.with_file_name("7.7.1.lock");
        std::fs::remove_file(&lock).unwrap();
        assert_eq!(found(&tools), None, "a folder Proofkin didn't make");
        std::fs::write(lock, "").unwrap();
        std::fs::remove_dir_all(&copy).unwrap();
        link_dir(&elsewhere, &copy);
        assert_eq!(found(&tools), None, "a version that is a link");
        let named = machine.root.path().join("named");
        std::fs::create_dir(&named).unwrap();
        link_dir(elsewhere.parent().unwrap(), &named.join("powershell"));
        assert_eq!(found(&named), None, "a tool's folder that is a link");
    }

    /// A link in Program Files to an install for one user or from the Store isn't one for all
    /// users.
    #[test]
    fn a_link_in_program_files_doesnt_make_an_install_one_for_all_users() {
        let machine = FakeMachine::new();
        let user = machine.install("Users/ann/pwsh", "pwsh.exe", "7.6.0");
        let store = machine.install("Program Files/WindowsApps/pwsh", "pwsh.exe", "7.6.0");
        std::fs::create_dir(machine.root.path().join("Program Files/PowerShell")).unwrap();
        let installs = machine.folder("Program Files/PowerShell");
        crate::llm::policy::tests::link_dir(&user, &installs.join("7"));
        crate::llm::policy::tests::link_dir(&store, &installs.join("8"));
        assert_eq!(machine.found(&POWERSHELL), None);

        // Nor one to all of Program Files, or to what programs share there: granted whole.
        let all = machine.folder("Program Files");
        let shared = machine.install("Program Files/Common Files", "app.exe", "");
        for (number, to) in [&user, &store, &all, &shared].into_iter().enumerate() {
            std::fs::write(to.join("python.exe"), "Python 3.13.1").unwrap();
            let link = all.join(format!("Python3{number}"));
            crate::llm::policy::tests::link_dir(to, &link);
        }
        assert_eq!(machine.found(&PYTHON), None);
    }

    /// Issue #4894: the folder of the file it leads to may have another `python.exe`, or none.
    #[test]
    fn a_python_exe_that_links_to_another_program_isnt_the_one_that_said_its_version() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as link_file;

        let machine = FakeMachine::new();
        let other = machine.install("Program Files/Python310", "python.exe", "Python 3.10.1");
        std::fs::write(other.join("newer.exe"), "Python 3.13.1").unwrap();
        let folder = machine.install("Program Files/Python313", "notes", "");
        if let Err(error) = link_file(other.join("newer.exe"), folder.join("python.exe")) {
            if cfg!(unix) {
                panic!("{error}");
            }
            eprintln!("skipped: this user may not link to a file: {error}");
            return;
        }
        assert_eq!(machine.found(&PYTHON), None);
    }

    /// Until the version this release names is there, the newest copy that will do of those
    /// other releases brought is used, and held by its own version.
    #[test]
    fn an_older_copy_that_will_do_is_used_and_held_until_the_named_version_is_there() {
        let machine = FakeMachine::new();
        machine.bring_version(&POWERSHELL, "7.3.9");
        assert_eq!(machine.found(&POWERSHELL), None, "too old");
        machine.bring_version(&POWERSHELL, "7.4.10");
        let older = machine.bring_version(&POWERSHELL, "7.5.0");
        let used = Some((older.clone(), [7, 5, 0], true));
        assert_eq!(machine.found(&POWERSHELL), used);
        let found = POWERSHELL.search(&machine.search(true)).unwrap();
        let held = POWERSHELL.hold(&found).unwrap().unwrap();

        let named = machine.bring(&POWERSHELL);
        assert_eq!(machine.found(&POWERSHELL), Some((named, [7, 7, 1], true)));
        let tools = older.parent().unwrap().parent().unwrap();
        let upgrade = || brought_tools::remove_older("powershell", "7.7.1", tools).unwrap();
        assert_eq!(upgrade().kept, [("7.5.0".into(), "in use".into())]);
        drop(held);
        assert_eq!(upgrade().removed, ["7.5.0"]);
    }

    /// Issue #4894: what `PATH` has first, the Store's shortcut or a user's own, never counts.
    #[test]
    fn python_is_the_machines_newest_for_all_users_from_3_11_on_else_proofkins_copy() {
        let mut machine = FakeMachine::new();
        assert_eq!(machine.found(&PYTHON), None, "none");
        let user = "Users/ann/AppData/Local";
        for at in [
            "Microsoft/WindowsApps",
            "Python/bin",
            "Programs/Python/Python313",
        ] {
            let folder = machine.install(&format!("{user}/{at}"), "python.exe", "Python 3.13.1");
            machine.path.push(folder);
        }
        for (at, says) in [
            (
                "WindowsApps/PythonSoftwareFoundation.Python.3.13",
                "Python 3.13.1",
            ),
            ("Python310", "Python 3.10.11"),
            ("Python314", "Python 3.14.0rc1"),
            ("SomeApp", "Python 3.12.1"),
        ] {
            machine.install(&format!("Program Files/{at}"), "python.exe", says);
        }
        assert_eq!(machine.found(&PYTHON), None);
        let copy = machine.bring(&PYTHON);
        assert_eq!(machine.found(&PYTHON), Some((copy, [3, 13, 18], true)));

        let oldest = machine.install("Program Files/Python311", "python.exe", "Python 3.11.0");
        assert_eq!(machine.found(&PYTHON), Some((oldest, [3, 11, 0], false)));
        let newer = machine.install("Program Files/Python312", "python.exe", "Python 3.12.4");
        machine.path.push(newer.clone());
        assert_eq!(machine.found(&PYTHON), Some((newer, [3, 12, 4], false)));
        assert_eq!(PYTHON.search(&machine.search(false)), None);
    }

    /// Another Python in the place of one that didn't start may start.
    #[test]
    fn a_python_that_didnt_start_in_the_sandbox_is_skipped_until_its_file_changes() {
        let machine = FakeMachine::new();
        let older = machine.install("Program Files/Python311", "python.exe", "Python 3.11.9");
        let newer = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let found = PYTHON.search(&machine.search(true)).unwrap();
        assert_eq!(found.folder, newer);
        PYTHON.note_start(&PYTHON.asked(&found), false);
        assert_eq!(machine.found(&PYTHON), Some((older, [3, 11, 9], false)));

        let program = std::fs::File::options();
        let program = program.clone().write(true).open(newer.join("python.exe"));
        let later = SystemTime::now() + Duration::from_secs(60);
        program.unwrap().set_modified(later).unwrap();
        assert_eq!(machine.found(&PYTHON), Some((newer, [3, 13, 1], false)));
    }

    /// Issue #4894: each time, or Proofkin would bring no copy for the second one.
    #[test]
    fn a_python_that_fails_again_after_its_file_changed_is_news_again() {
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let found = PYTHON.search(&machine.search(true)).unwrap();
        let change = |minutes: u64| {
            let program = std::fs::File::options();
            let program = program.clone().write(true).open(folder.join("python.exe"));
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(minutes * 60);
            program.unwrap().set_modified(at).unwrap();
        };
        // The third is the first one's file again.
        for minutes in [1, 2, 1] {
            change(minutes);
            assert!(PYTHON.starts(&found), "nothing is known of it");
            let asked = PYTHON.asked(&found);
            assert!(PYTHON.note(&asked, Start::NotStarted));
            assert!(!PYTHON.note(&asked, Start::NotStarted), "said once");
        }
        let asked = PYTHON.asked(&found);
        assert!(PYTHON.note(&asked, Start::Started));
        let mut told = own_not_started();
        told.borrow_and_update();
        PYTHON.note_start(&asked, false);
        assert!(told.has_changed().unwrap());
    }

    /// Issue #4894: a run gets one that is known to start, and a check the one to find out of.
    #[test]
    fn a_new_python_takes_the_place_of_one_that_started_only_once_it_did_too() {
        let machine = FakeMachine::new();
        let copy = machine.bring(&PYTHON);
        let search = machine.search(true);
        let used = || {
            (
                located(&machine).python.unwrap(),
                PYTHON.search(&search).unwrap(),
            )
        };
        let (first, _) = used();
        assert_eq!(first.folder, copy);
        PYTHON.note_start(&PYTHON.asked(&first), true);

        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let (runs, checks) = used();
        assert_eq!((runs, &checks.folder), (first.clone(), &own));
        PYTHON.note_start(&PYTHON.asked(&checks), true);
        assert_eq!(used(), (checks.clone(), checks.clone()));
        PYTHON.note_start(&PYTHON.asked(&checks), false);
        assert_eq!(used(), (first.clone(), first));
    }

    /// Issue #4894.
    #[test]
    fn proofkins_python_is_one_fixed_build_for_each_architecture() {
        let brought = PYTHON.brought.unwrap();
        for arch in ["x86_64", "aarch64"] {
            let archive = brought.archive(arch).unwrap();
            let name = format!(
                "cpython-{}+20261215-{arch}-pc-windows-msvc-install_only_stripped.tar.gz",
                brought.version
            );
            let url = format!(
                "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/{}",
                name.replace('+', "%2B")
            );
            assert_eq!((archive.name, archive.url), (&*name, &*url));
            assert_eq!(archive.root, Some("python"));
        }
    }

    /// The tools of a model's shell on `machine`.
    fn located(machine: &FakeMachine) -> BuildTools {
        BuildTools::locate(None, Some(&machine.search(true)))
    }

    /// Issue #4894: its own folder and that of its `python3`, in no credential store nor with one
    /// inside.
    #[test]
    fn python_is_granted_by_its_own_folder_and_never_with_a_credential_store() {
        let own = |machine: &FakeMachine| {
            machine.install("Program Files/Python313", "python.exe", "Python 3.13.1")
        };
        let copy = |machine: &FakeMachine| machine.bring(&PYTHON);
        for has in [&own as &dyn Fn(&FakeMachine) -> PathBuf, &copy] {
            let machine = FakeMachine::new();
            let folder = has(&machine);
            let tools = located(&machine);
            let python3 = tools.python3.clone().unwrap();
            let granted = tools.readable(&[]);
            assert_eq!(granted, [folder.clone(), python3.clone()]);
            assert_eq!(tools.shell_folders(), granted);
            let first = [python3.join("Scripts"), folder.clone()];
            assert_eq!(tools.first_on_path(&granted), first);
            let program = folder.join("python.exe");
            assert_eq!(tools.python_program(&granted), Some(program));
            assert!(tools.runs_python(&granted));

            for own in &granted {
                let above = own.parent().unwrap().to_path_buf();
                for secret in [own.join(".aws"), own.clone(), above] {
                    let left = tools.readable(std::slice::from_ref(&secret));
                    assert!(!left.contains(own), "{secret:?}");
                    let runs = left.contains(&folder);
                    assert_eq!(tools.python_program(&left).is_some(), runs, "{secret:?}");
                    assert_eq!(tools.runs_python(&left), runs, "{secret:?}");
                    let first = tools.first_on_path(&left);
                    assert_eq!(!first.is_empty(), runs, "{secret:?}");
                }
            }

            // The model is told of one that is there but hangs or doesn't start, and of one that
            // is gone, of which no check says anything.
            let python = tools.python.as_ref().unwrap();
            let asked = PYTHON.asked(python);
            PYTHON.note_hung(&asked);
            assert!(!tools.runs_python(&granted));
            PYTHON.note_start(&asked, false);
            assert!(!tools.runs_python(&granted));
            std::fs::remove_file(folder.join("python.exe")).unwrap();
            assert!(PYTHON.starts(python) && !tools.runs_python(&granted));
        }
        assert!(!BuildTools::default().runs_python(&[]), "none");
    }

    /// Issue #4894: the sandbox would read it with the rest of that folder.
    #[test]
    fn a_python_whose_folder_has_a_credential_store_gives_way_to_the_next() {
        use crate::llm::policy::{HOME_SECRETS, tests::link_dir};
        let machine = FakeMachine::new();
        let older = machine.install("Program Files/Python312", "python.exe", "Python 3.12.1");
        let folder = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let elsewhere = machine.install("elsewhere", "notes", "");
        let used = || located(&machine).python.unwrap().folder;
        for name in HOME_SECRETS {
            assert_eq!(used(), folder);
            let store = folder.join(name);
            std::fs::create_dir_all(&store).unwrap();
            assert_eq!(used(), older, "{name}");
            std::fs::remove_dir(&store).unwrap();
        }
        link_dir(&elsewhere, &folder.join(HOME_SECRETS[0]));
        assert_eq!(used(), older);

        // The same of Proofkin's copy, and of the folder of a `python3`.
        let machine = FakeMachine::new();
        let copy = machine.bring(&PYTHON);
        let python3 = located(&machine).python3.unwrap();
        for folder in [python3.clone(), python3.join("Scripts")] {
            let store = folder.join(HOME_SECRETS[0]);
            std::fs::create_dir(&store).unwrap();
            let tools = located(&machine);
            assert!(tools.python.is_some());
            let users = machine.folder("local/tools/python3");
            assert_eq!(tools.python3.unwrap().parent(), Some(&*users));
            std::fs::remove_dir(&store).unwrap();
        }
        std::fs::create_dir(copy.join(HOME_SECRETS[0])).unwrap();
        assert_eq!(located(&machine).python, None);
        let older = machine.bring_version(&PYTHON, "3.12.1");
        assert_eq!(located(&machine).python.unwrap().folder, older);
    }

    /// Issue #4894: as between a run's look for its tools and its session.
    #[test]
    fn a_python_found_before_a_credential_store_came_is_granted_no_more() {
        use crate::llm::policy::HOME_SECRETS;
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let tools = located(&machine);
        let python3 = tools.python3.clone().unwrap();
        let both = [folder.clone(), python3.clone()];
        for (at, left) in [
            (folder.clone(), &both[1..]),
            (python3.clone(), &both[..1]),
            (python3.join(PYTHON3_ON_PATH), &both[..1]),
        ] {
            assert_eq!(tools.readable(&[]), both);
            let store = at.join(HOME_SECRETS[0]);
            std::fs::create_dir(&store).unwrap();
            let granted = tools.readable(&[]);
            assert_eq!(granted, left, "{at:?}");
            assert_eq!(tools.python_program(&granted).is_some(), at != folder);
            std::fs::remove_dir(&store).unwrap();
        }
    }

    /// Issue #4894: by its own path or one through a link, but not what a link beside it leads to.
    #[test]
    fn a_command_may_name_the_python_by_its_full_path_but_nothing_beside_it() {
        use crate::llm::policy::tests::link_dir;
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        for beside in ["pythonw.exe", "python313.dll", "pip.exe"] {
            std::fs::write(folder.join(beside), "").unwrap();
        }
        let user = machine.install("Users/ann/Python313", "python.exe", "Python 3.13.1");
        link_dir(&user, &folder.join("users"));
        #[cfg(unix)]
        for program in ["python.exe", "pythonw.exe", "pip.exe", "users/python.exe"] {
            use std::os::unix::fs::PermissionsExt;
            let runs = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(folder.join(program), runs).unwrap();
        }
        let tools = located(&machine);
        let program = tools.python_program(&tools.readable(&[])).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let plain = crate::llm::policy::Workspace::new(dir.path()).unwrap();
        let workspace = plain.clone().with_program(Some(&program));
        let run = |program: &Path| format!("& '{}' scripts/a.py", program.display());
        assert!(plain.check_command(&run(&program)).is_some());
        let linked = machine.root.path().join("linked");
        link_dir(&folder, &linked);
        for folder in [folder, linked] {
            let named = workspace.check_command(&run(&folder.join("python.exe")));
            assert_eq!(named, None);
            for other in "pythonw.exe python313.dll pip.exe users/python.exe .".split(' ') {
                let refused = workspace.check_command(&run(&folder.join(other)));
                assert!(refused.is_some(), "{other}");
            }
        }
        for name in ["python", "python3"] {
            let named = workspace.check_command(&format!("{name} scripts/a.py"));
            assert_eq!(named, None);
        }
    }

    /// Issue #4894: an alias to a user's Python, say, or to one of another version.
    #[test]
    fn a_python3_beside_python_counts_only_if_it_is_the_same_program() {
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let beside = folder.join("python3.exe");
        std::fs::write(&beside, "Python 3.13.1").unwrap();
        let tools = located(&machine);
        assert_eq!(tools.python3, None);
        let first = tools.first_on_path(&tools.readable(&[]));
        assert_eq!(first, std::slice::from_ref(&folder));

        std::fs::write(&beside, "Python 3.12.1").unwrap();
        let tools = located(&machine);
        let made = tools.python3.clone().unwrap().join("Scripts");
        assert!(made.join("python3.ps1").is_file());
        let first = tools.first_on_path(&tools.readable(&[]));
        assert_eq!(first, [made, folder.clone()], "ahead of the other one");

        // A copy elsewhere runs with what is beside it there.
        let other = machine.install("Users/ann/Python313", "python.exe", "Python 3.13.1");
        assert!(!same_program(
            &other.join("python.exe"),
            &folder.join("python.exe")
        ));
        #[cfg(unix)]
        {
            std::fs::remove_file(&beside).unwrap();
            std::os::unix::fs::symlink(other.join("python.exe"), &beside).unwrap();
            assert!(located(&machine).python3.is_some());
        }
    }

    /// Issue #4894: whatever its folder is named, and with no script that a machine's policy may
    /// refuse.
    #[test]
    fn python3_is_the_launcher_that_the_pythons_own_venv_module_has() {
        let machine = FakeMachine::new();
        let at = "Program Files/Python313_日本語";
        let folder = machine.install(at, "python.exe", "Python 3.13.1");
        let launchers = format!("{at}/Lib/venv/scripts/nt");
        let mut made = Vec::new();
        for (name, holds) in [("python.exe", "3.12's"), ("venvlauncher.exe", "3.13's")] {
            machine.install(&launchers, name, holds);
            let python3 = located(&machine).python3.unwrap();
            let on_path: Vec<_> = std::fs::read_dir(python3.join("Scripts"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(on_path, ["python3.exe"]);
            let launcher = python3.join("Scripts/python3.exe");
            assert_eq!(std::fs::read_to_string(launcher).unwrap(), holds);
            let says = std::fs::read_to_string(python3.join("pyvenv.cfg")).unwrap();
            let home = format!("home = {}", folder.display());
            assert_eq!(says.lines().next(), Some(&*home));
            made.push(python3);
        }
        // A running shell may use the first.
        assert!(made[0] != made[1] && made[0].is_dir(), "{made:?}");
    }

    /// Issue #4894: a model's `python3` would else be a program that somebody else may write.
    #[test]
    fn a_venv_launcher_that_a_link_has_elsewhere_is_never_the_python3() {
        use crate::llm::policy::tests::link_dir;
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as link_file;

        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let theirs = machine.install("Users/ann/nt", "venvlauncher.exe", "theirs");
        let venv = machine.install("Program Files/Python313/Lib/venv/scripts", "notes", "");
        let is_script = || {
            let on_path = located(&machine).python3.unwrap().join(PYTHON3_ON_PATH);
            on_path.join("python3.ps1").is_file() && !on_path.join("python3.exe").exists()
        };
        link_dir(&theirs, &venv.join("nt"));
        assert!(is_script(), "its folder is a link");

        std::fs::rename(venv.join("nt"), venv.join("linked")).unwrap();
        std::fs::create_dir(venv.join("nt")).unwrap();
        let launcher = venv.join("nt/venvlauncher.exe");
        if let Err(error) = link_file(theirs.join("venvlauncher.exe"), launcher) {
            if cfg!(unix) {
                panic!("{error}");
            }
            eprintln!("skipped: this user may not link to a file: {error}");
            return;
        }
        assert!(is_script(), "it is a link itself");
    }

    /// Issue #4894: as beside a program that all users share. Nothing is made where a link leads.
    #[test]
    fn python3_is_made_in_the_users_folder_where_it_cant_be_beside_the_program() {
        use crate::llm::policy::tests::link_dir;
        let machine = FakeMachine::new();
        machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        let elsewhere = machine.install("elsewhere", "theirs", "");
        let beside = machine.install("proofkin/tools", "python3", "a file");
        let users = machine.install("local/tools", "notes", "");
        let made = located(&machine).python3.unwrap();
        assert_eq!(made.parent(), Some(&*users.join("python3")));

        std::fs::remove_file(beside.join("python3")).unwrap();
        link_dir(&elsewhere, &beside.join("python3"));
        assert_eq!(located(&machine).python3, Some(made));
        std::fs::remove_dir_all(users.join("python3")).unwrap();
        link_dir(&elsewhere, &users.join("python3"));
        assert_eq!(located(&machine).python3, None);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
    }

    /// Issue #4894: with a real Python, the first on `PATH`. Without one it is skipped.
    #[cfg(windows)]
    #[test]
    fn python3_passes_every_argument_on_as_it_is_to_the_real_python() {
        let says = "import sys; print(ascii(sys.argv[1:]), ascii(sys.base_prefix))";
        let ask = ["-c", "import sys; print(sys.base_prefix)"];
        let base = answer(Path::new("python.exe"), &ask, VERSION_LIMIT);
        let python = base.map(|base| FoundTool {
            folder: PathBuf::from(base.trim()),
            version: [3, 13, 0],
            brought: false,
        });
        let Some(python) = python.filter(|python| venv_launcher(python).is_some()) else {
            eprintln!("skipped: no Python with its venv module is on PATH here");
            return;
        };
        let machine = FakeMachine::new();
        let tools = machine.root.path().join("Zoë O'Brien");
        let python3 = python3_in(&python, &tools).unwrap();
        let out = std::process::Command::new(python3.join("Scripts").join("python3.exe"))
            .args(["-c", says, "--", "a,b", "c  d", "\"e\"\n%f%", ""])
            .env_remove("PYTHONHOME")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let passed = r#"['--', 'a,b', 'c  d', '"e"\n%f%', ''] "#;
        let base = said
            .strip_prefix(passed)
            .unwrap_or_else(|| panic!("{out:?}"));
        let folder = python.folder.display().to_string().replace('\\', "\\\\");
        assert!(
            base.trim().trim_matches('\'').eq_ignore_ascii_case(&folder),
            "{base}"
        );
    }

    /// Issue #4894: in the shell that the Copilot CLI starts, ahead of the Store's shortcuts, with
    /// the same arguments, also where Proofkin is in the folder of a user whose name a script can't
    /// hold. The Python here is Windows' command prompt, which runs from any folder. Without a
    /// PowerShell 7 it is skipped, but not in CI.
    #[cfg(windows)]
    #[test]
    fn python_and_python3_both_run_the_python_found_ahead_of_the_stores_shortcuts() {
        let Some(pwsh) = POWERSHELL.search(&Search::here()) else {
            assert!(std::env::var_os("CI").is_none(), "{}", POWERSHELL.help);
            eprintln!("skipped: no PowerShell 7 here: {}", POWERSHELL.help);
            return;
        };
        let machine = FakeMachine::new();
        let store = machine.install("Users/ann/WindowsApps", "python.exe", "");
        std::fs::write(store.join("python3.exe"), "").unwrap();
        machine.bring(&PYTHON);
        let zoes = machine.root.path().join("Zoë O'Brien");
        std::fs::rename(machine.root.path().join("proofkin"), &zoes).unwrap();
        machine.install("Program Files/Python313", "python.exe", "");
        for brought in [false, true] {
            let search = Search {
                version: &|_| Some("Python 3.13.1".to_owned()),
                tools: Some(zoes.join("tools")),
                ..machine.search(true)
            };
            let tools = BuildTools::locate(None, Some(&search));
            let python = tools.python.as_ref().unwrap();
            assert_eq!(python.brought, brought);
            let prompt = std::env::var_os("ComSpec").unwrap();
            std::fs::copy(prompt, python.folder.join("python.exe")).unwrap();
            let mut path = tools.first_on_path(&tools.readable(&[]));
            path.push(store.clone());
            let script = "foreach ($name in 'python', 'python3') { \
                          & $name /d /c echo 1,b '&' exit 3; \
                          \"$name ended: $LASTEXITCODE\" }; \
                          & $env:ComSpec /d /c 'python3 /d /c exit 4'; \"cmd: $LASTEXITCODE\"";
            let out = std::process::Command::new(pwsh.folder.join("pwsh.exe"))
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .env("PATH", std::env::join_paths(path).unwrap())
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert_eq!(said.matches("1,b").count(), 2, "{out:?}");
            for ended in ["python ended: 3", "python3 ended: 3", "cmd: 4"] {
                assert!(said.contains(ended), "{ended}: {out:?}");
            }
            // The copy takes its place.
            let _ = std::fs::remove_dir_all(machine.root.path().join("Program Files/Python313"));
        }
    }

    /// Work may need the Node.js the machine has, whatever its version: Proofkin's takes the
    /// place of none.
    #[test]
    fn node_is_the_machines_whatever_its_version_else_on_windows_proofkins_copy() {
        let mut machine = FakeMachine::new();
        assert_eq!(machine.found(&NODE), None);
        let copy = machine.bring(&NODE);
        assert_eq!(machine.found(&NODE), Some((copy, [26, 15, 1], true)));
        assert_eq!(NODE.search(&machine.search(false)), None);

        // Only the first on PATH counts: it is the one a command runs.
        let first = machine.node_on_path("nodejs", "v16.20.2");
        machine.node_on_path("other", "v22.1.0");
        assert_eq!(machine.found(&NODE), Some((first, [16, 20, 2], false)));
    }

    /// A version manager may put only a script on `PATH`: the sandbox gets the folder of the
    /// Node.js that one runs, and neither Proofkin's copy nor a later one takes its place.
    #[cfg(windows)]
    #[test]
    fn a_node_cmd_on_path_is_the_machines_node_it_runs_unless_a_node_exe_is_beside_it() {
        let mut machine = FakeMachine::new();
        let copy = machine.bring(&NODE);
        let real = machine.install("versions/22", "node.exe", "v22.1.0");
        let script = format!("@echo {}\r\n", real.join("node.exe").display());
        let shims = machine.install("shims", "node.cmd", &script);
        machine.path.push(shims.clone());
        machine.node_on_path("later", "v24.1.0");
        assert_eq!(machine.found(&NODE), Some((real, [22, 1, 0], false)));

        std::fs::write(shims.join("node.exe"), "v20.1.0").unwrap();
        let beside = Some((shims.clone(), [20, 1, 0], false));
        assert_eq!(machine.found(&NODE), beside);

        // A script that runs no Node.js is none.
        std::fs::remove_file(shims.join("node.exe")).unwrap();
        std::fs::write(shims.join("node.cmd"), "@exit /b 1\r\n").unwrap();
        assert_eq!(machine.found(&NODE), Some((copy, [26, 15, 1], true)));
    }

    /// As a version manager's script may that starts an updater and ends.
    #[test]
    fn a_program_whose_output_stays_open_has_no_version_and_what_it_started_ends() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(NODE_NAMES[NODE_NAMES.len() - 1]);
        #[cfg(windows)]
        {
            let waits =
                "@powershell -NoProfile -Command Start-Sleep 3\r\n@echo late>\"%~dp0late\"\r\n";
            std::fs::write(dir.path().join("waits.cmd"), waits).unwrap();
            let starts = "@echo v22.1.0\r\n@start /b cmd /c \"%~dp0waits.cmd\"\r\n";
            std::fs::write(&program, starts).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let starts = "#!/bin/sh\necho v22.1.0\n(sleep 5; echo late >\"${0%/*}/late\") &\n";
            std::fs::write(&program, starts).unwrap();
            let runs = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&program, runs).unwrap();
        }
        let said = answer(&program, &["--version"], Duration::from_secs(1));
        assert_eq!(said, None);
        std::thread::sleep(Duration::from_secs(7));
        assert!(!dir.path().join("late").exists(), "what it started ran on");
    }

    /// As that script may with an updater whose output goes elsewhere. On Windows the job ends it.
    #[cfg(unix)]
    #[test]
    fn what_a_program_that_said_its_version_left_running_ends_with_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("node");
        let starts = "#!/bin/sh\necho v22.1.0\n\
                      (sleep 3; echo late >\"${0%/*}/late\") >/dev/null 2>&1 &\n";
        std::fs::write(&program, starts).unwrap();
        let runs = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&program, runs).unwrap();
        let said = answer(&program, &["--version"], VERSION_LIMIT);
        assert_eq!(said.as_deref().map(str::trim), Some("v22.1.0"));
        std::thread::sleep(Duration::from_secs(6));
        assert!(!dir.path().join("late").exists(), "what it started ran on");
    }

    #[test]
    fn a_program_in_a_relative_folder_on_path_is_never_the_machines() {
        // This test's own program, whose folder is known by both its paths where it was built in
        // the folder it runs in.
        let program = std::env::current_exe().unwrap();
        let name = program.file_name().unwrap().to_str().unwrap();
        let folder = program.parent().unwrap();
        assert!(on_path(folder.as_os_str(), &[name]).is_some());
        if let Ok(relative) = folder.strip_prefix(std::env::current_dir().unwrap()) {
            assert!(relative.join(name).is_file());
            assert!(on_path(relative.as_os_str(), &[name]).is_none());
        }
    }

    #[test]
    fn a_tools_version_is_read_from_what_it_says() {
        for (said, version) in [
            ("PowerShell 7.7.1\r\n", Some([7, 7, 1])),
            ("PowerShell 7.7.0-preview.1", Some([7, 7, 0])),
            ("v26.15.1\n", Some([26, 15, 1])),
            ("git version 2.47.1.windows.1", Some([2, 47, 1])),
            ("Volta error: Node is not available.", None),
        ] {
            assert_eq!(version_in(said), version, "{said}");
        }
    }

    /// What the PowerShell 7 row is for: Windows PowerShell 5.1 takes a program that writes to
    /// its error stream under `2>&1` for a failure, whatever it ends with. Without a PowerShell 7
    /// it is skipped, but not in CI, whose machines have one.
    #[cfg(windows)]
    #[test]
    fn in_powershell_7_only_a_programs_exit_code_makes_it_fail_whatever_it_writes_to_stderr() {
        let Some(pwsh) = POWERSHELL.search(&Search::here()) else {
            assert!(std::env::var_os("CI").is_none(), "{}", POWERSHELL.help);
            eprintln!("skipped: no PowerShell 7 here: {}", POWERSHELL.help);
            return;
        };
        for (code, succeeded) in [(0, "True"), (101, "False")] {
            let script = format!(
                "$ErrorActionPreference = 'Stop'; \
                 cmd /d /c 'echo a note 1>&2& exit {code}' 2>&1; \
                 \"succeeded: $?, code: $LASTEXITCODE\"; exit $LASTEXITCODE"
            );
            let out = std::process::Command::new(pwsh.folder.join("pwsh.exe"))
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            let told = format!("succeeded: {succeeded}, code: {code}");
            assert!(said.contains("a note") && said.contains(&told), "{out:?}");
            assert_eq!(out.status.code(), Some(code), "{out:?}");
        }
    }
}
