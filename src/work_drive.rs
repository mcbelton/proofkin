//! `proofkin setup work-drive --profile P` (issue #2268): puts a profile's work folders, its
//! worktrees, its clones and the toolchains' caches (see [`crate::work_folders`]), where its
//! builds run fast on the OS it runs on, as `proofkin doctor` checks them:
//!
//! - Windows: on a Dev Drive, which Defender scans in performance mode, after each write. It
//!   makes one, a dynamic VHDX formatted as a Dev Drive, with a scheduled task that does nothing
//!   but mount it ([`mount_task`]), asking for elevation once for both, and repairs the task an
//!   earlier release made. The worktrees and clones move
//!   there by the profile's work folder (see [`crate::work_dir`]), and the toolchains' caches
//!   by their variables (CARGO_HOME, RUSTUP_HOME…) for the owner's account: no junction.
//! - WSL: onto the distribution's own file system, by the profile's work folder.
//! - macOS: out of Spotlight and Time Machine, by their exclusions.
//! - Elsewhere (Linux) it changes nothing, and says why.
//!
//! It shows each step before it acts and acts only once the owner agrees; with `--dry-run` it
//! shows them and changes nothing. It refuses while the profile's agent runs, a task or check
//! works in its worktrees, or, when it moves the caches every agent here uses, while another
//! agent, a task or a check runs on the machine. It never changes antivirus exclusions, which
//! are each organization's security decision, and says so.
//!
//! Copies go gently ([`copy`]): one thread at low priority, pausing while the processors are
//! busy, since a fast copy starved the boss's web UI on 2026-12-12. Each copy is compared with
//! its original before anything points at it, and the originals go last, following no link, so
//! a setup that stops or fails loses nothing; run again, it goes on where it stopped. Every OS
//! command goes through [`Machine`], with its arguments as they are and no shell: tests fake
//! it, so no test changes the machine.

use std::ffi::OsString;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::profile::{Profile, REPOS, WORKTREES};
use crate::resources::{folder_size, gib};
use crate::setup::ToolError;
use crate::work_dir::How;
use crate::work_folders::{
    Allowed, Os, OsFacts, antivirus, dev_drives_allowed, joined, on_trusted_dev_drive,
    on_windows_file_system, overlap, plain, spotlight_indexes, time_machine_backs_up,
    trusted_dev_drive, volume_of, work_folders,
};
use crate::worktree::{NumberedWorktree, numbered_worktrees};

pub mod copy;
pub(crate) mod missing;
mod mount_task;
mod system;

pub use copy::Pace;
pub use missing::{MissingDrive, missing_drive};
pub(crate) use mount_task::finding;
pub use system::SystemMachine;
pub(crate) use system::windows_folder;

use copy::{BUSY_PERCENT, Copied, Event};
use mount_task::{MOUNT_VERSION, mounted, problems, there, try_task};

/// The Dev Drive's largest size the setup offers, in GB, and the least Windows makes.
const DEFAULT_SIZE_GB: u64 = 100;
const MIN_SIZE_GB: u64 = 50;
const GIB: u64 = 1 << 30;
/// The Dev Drive's volume label.
const LABEL: &str = "Proofkin";
/// The scheduled task that mounts it.
const MOUNT_TASK: &str = r"Proofkin\Mount work drive";
/// The work folder on the Dev Drive, and in WSL in the home folder.
const WORK_FOLDER: &str = "proofkin";
const WSL_FOLDER: &str = "proofkin-work";
/// The machine's record of its work drive, in the Proofkin home.
const RECORD: &str = "work-drive.json";
/// The file that keeps Spotlight out of a folder, as `proofkin doctor` checks it.
const NEVER_INDEX: &str = ".metadata_never_index";
/// The end of a copy's name beside its new place, until it moves there.
const STAGED: &str = ".proofkin-copy";
/// What the owner reads of antivirus, on every OS.
const ANTIVIRUS: &str = "Antivirus exclusions stay as they are: what antivirus scans is each \
    organization's security decision, and Proofkin never changes it.";

/// The toolchains' caches the setup moves on Windows by pointing their variable at the new
/// place for the owner's account (see [`crate::work_folders::work_folders`]): what doctor calls
/// each, its variable, and its folder in the work folder's `caches`.
const CACHES: &[(&str, &str, &str)] = &[
    ("CARGO_HOME", "CARGO_HOME", "cargo"),
    ("RUSTUP_HOME", "RUSTUP_HOME", "rustup"),
    ("the npm cache", "npm_config_cache", "npm"),
    ("the Yarn cache", "YARN_CACHE_FOLDER", "yarn"),
    ("the pip cache", "PIP_CACHE_DIR", "pip"),
    ("the uv cache", "UV_CACHE_DIR", "uv"),
    ("the Go module cache", "GOMODCACHE", "go-mod"),
    ("the Go build cache", "GOCACHE", "go-build"),
    ("the NuGet packages", "NUGET_PACKAGES", "nuget"),
    ("Gradle's home", "GRADLE_USER_HOME", "gradle"),
];

/// A program to run with its arguments as they are, through no shell, and what it reads on its
/// standard input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsCommand {
    pub program: String,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
}

impl OsCommand {
    fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            input: None,
        }
    }

    fn reading(self, input: &str) -> Self {
        Self {
            input: Some(input.to_owned()),
            ..self
        }
    }

    /// How the owner reads it: the program and its arguments, those with spaces in quotes,
    /// then the lines it reads.
    pub fn lines(&self) -> Vec<String> {
        let mut line = self.program.clone();
        for arg in &self.args {
            line.push(' ');
            match arg.is_empty() || arg.contains(char::is_whitespace) {
                true => line += &format!("\"{arg}\""),
                false => line += arg,
            }
        }
        let Some(input) = &self.input else {
            return vec![line];
        };
        let mut lines = vec![line + ", reading:"];
        lines.extend(
            input
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| format!("  {line}")),
        );
        lines
    }
}

/// What the elevated process does, in order (see [`Machine::run_elevated`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Elevated {
    /// Makes the folder that holds the Dev Drive's file, and those above it that aren't there,
    /// as an administrator, each with a protected DACL that lets only SYSTEM and administrators
    /// use it, so no other account can change the file SYSTEM mounts at start-up. One there
    /// already must be theirs and no link (a junction or symbolic link), and gets that DACL.
    MakeFolder(PathBuf),
    /// Runs diskpart on `script`, which the elevated process writes in a new file in `folder`
    /// (the one [`Elevated::MakeFolder`] made): with `/s`, diskpart stops at the first command
    /// that fails, and so does the batch.
    Diskpart {
        folder: PathBuf,
        script: String,
    },
    /// Checks that drive `letter` is a partition of the disk image `vhdx`, attached, as Windows'
    /// storage cmdlets say, and has no file system yet: so the format that follows formats the
    /// new Dev Drive, never another volume that has the letter.
    CheckDrive {
        vhdx: PathBuf,
        letter: char,
    },
    /// Makes the drive's scheduled task, in place of one there already, from the definition the
    /// elevated process itself builds (see [`mount_task::definition`]).
    MakeTask(Drive),
    /// Runs that task once as SYSTEM and waits for what it came to (see [`try_task`]): with
    /// `detach`, with the drive detached first, unless something uses it.
    TryTask {
        drive: Drive,
        detach: bool,
    },
    Run(OsCommand),
}

impl Elevated {
    fn lines(&self) -> Vec<String> {
        match self {
            Self::MakeFolder(path) => vec![format!(
                "make the folder {}, which only SYSTEM and administrators may use",
                path.display()
            )],
            Self::Diskpart { folder, script } => {
                let mut lines = vec![format!(
                    "diskpart /s, with a script it writes in {}, reading:",
                    folder.display()
                )];
                lines.extend(
                    script
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(|line| format!("  {line}")),
                );
                lines
            }
            Self::CheckDrive { vhdx, letter } => vec![format!(
                "check that {letter}: is the partition diskpart made of {}, with no file system \
                 yet",
                vhdx.display()
            )],
            Self::MakeTask(drive) => {
                let mut lines = vec![format!(
                    "make the scheduled task {}, which SYSTEM runs in Windows PowerShell when \
                     Windows starts and when someone signs in, also on battery, reading:",
                    drive.task
                )];
                lines.extend(
                    mount_task::script_lines(drive)
                        .into_iter()
                        .map(|line| format!("  {line}")),
                );
                lines
            }
            Self::TryTask { drive, detach } => vec![format!(
                "run the task {} once as SYSTEM{}, and check that {}: is a partition of {}",
                drive.task,
                match detach {
                    true => ", with the drive detached first unless something uses it",
                    false => "",
                },
                drive.letter,
                drive.vhdx.display()
            )],
            Self::Run(command) => command.lines(),
        }
    }

    /// The program it runs, if any, as the elevated process runs it: diskpart's script is in a
    /// file it names as it runs, and the check runs Windows' own PowerShell.
    fn command(&self) -> Option<OsCommand> {
        match self {
            Self::MakeFolder(_) => None,
            Self::Diskpart { script, .. } => {
                Some(OsCommand::new("diskpart", &["/s"]).reading(script))
            }
            Self::CheckDrive { vhdx, letter } => {
                Some(powershell(&check_drive_script(vhdx, *letter)))
            }
            Self::MakeTask(drive) => Some(
                OsCommand::new("schtasks", &["/Create", "/TN", &drive.task, "/XML", "/F"])
                    .reading(&mount_task::script_lines(drive).join("\n")),
            ),
            Self::TryTask { drive, .. } => {
                Some(OsCommand::new("schtasks", &["/Run", "/TN", &drive.task]))
            }
            Self::Run(command) => Some(command.clone()),
        }
    }
}

/// Windows' own PowerShell, running `script`.
fn powershell(script: &str) -> OsCommand {
    OsCommand::new(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

/// The PowerShell that fails, saying why, unless drive `letter` is a partition of the disk
/// image `vhdx`, attached: its disk is the image's, by Windows' storage cmdlets.
fn check_drive_script(vhdx: &Path, letter: char) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $image = Get-DiskImage -ImagePath {}; \
         $part = Get-Partition -DriveLetter {letter} -ErrorAction SilentlyContinue; \
         if (-not $image.Attached -or $null -eq $part -or $part.DiskNumber -ne $image.Number) \
         {{ throw '{letter}: is not a partition of the disk image' }}",
        single_quoted(&vhdx.to_string_lossy())
    )
}

/// The machine the setup changes: the program's is [`SystemMachine`]; tests fake it, so no
/// test changes the machine.
pub trait Machine {
    /// Its facts, as doctor reads them.
    fn facts(&self) -> &dyn OsFacts;
    /// Runs `command`, with its arguments as they are and no shell: what it printed.
    fn run(&self, command: &OsCommand) -> Result<String, ToolError>;
    /// Does `batch` in one elevated process, so Windows asks for elevation once: what it said
    /// of each step.
    fn run_elevated(&self, batch: &[Elevated]) -> Result<String, ToolError>;
    /// The drive letters no volume has (Windows).
    fn free_letters(&self) -> Vec<char>;
    /// Where the root of drive `letter` is (Windows).
    fn drive_root(&self, letter: char) -> PathBuf;
    /// The free bytes on the volume that holds `path`, or the nearest folder above it.
    fn free_space(&self, path: &Path) -> Option<u64>;
    /// The account's own PATH (Windows), as the registry keeps it: none when the account has
    /// none; why not, when it can't be read, or isn't text.
    fn account_path(&self) -> Result<Option<AccountPath>, String>;
    /// Writes the account's own PATH (Windows), then tells running programs the environment
    /// changed, as setx does.
    fn set_account_path(&self, path: &AccountPath) -> Result<(), String>;
    /// Makes the work folder `folder`, and those above it, unless it is there: on Windows so
    /// that only the account, SYSTEM and administrators may use it, as the account's own folders
    /// are, so no other account on the machine can change what runs from it. One there already
    /// must be theirs, and no link.
    fn make_work_folder(&self, folder: &Path) -> Result<(), String>;
    /// How its copies keep it responsive.
    fn pace(&self) -> &dyn Pace;
}

/// The owner, who answers the setup's questions.
pub trait Owner {
    /// Asks `question`: the answer, or `default` for none.
    fn ask(&self, question: &str, default: &str) -> Result<String>;
    /// Asks a yes-or-no question: whether the owner said yes.
    fn agrees(&self, question: &str) -> Result<bool>;
}

/// The owner at this terminal.
pub struct Terminal;

impl Terminal {
    fn read(question: &str) -> Result<String> {
        print!("{question} ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        Ok(answer.trim().to_owned())
    }
}

impl Owner for Terminal {
    fn ask(&self, question: &str, default: &str) -> Result<String> {
        if !std::io::stdin().is_terminal() {
            return Ok(default.to_owned());
        }
        let answer = Self::read(&format!("{question} [{default}]"))?;
        // A path pasted in quotes, as Explorer's Copy as path gives it.
        let answer = answer.trim_matches('"').trim();
        Ok(match answer.is_empty() {
            true => default.to_owned(),
            false => answer.to_owned(),
        })
    }

    fn agrees(&self, question: &str) -> Result<bool> {
        ensure!(
            std::io::stdin().is_terminal(),
            "nothing changed: there is no terminal to ask you on. Run it in a terminal, or with \
             --dry-run to see its steps"
        );
        let answer = Self::read(&format!("{question} [y/N]"))?.to_ascii_lowercase();
        Ok(matches!(answer.as_str(), "y" | "yes"))
    }
}

/// What the owner asked of `proofkin setup work-drive`.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Show the steps, and change nothing.
    pub dry_run: bool,
    /// Windows: the Dev Drive's file, a VHDX.
    pub vhdx: Option<PathBuf>,
    /// Windows: its largest size, in GB.
    pub size_gb: Option<u64>,
    /// The work folder to move to: in WSL on the distribution's own file system, on Windows on
    /// a Dev Drive the machine has already.
    pub to: Option<PathBuf>,
}

/// What a setup came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// There is nothing to do, or nothing it can do here: it said why.
    Nothing,
    /// It showed the steps (`--dry-run`).
    Shown,
    /// The owner said no.
    Declined,
    /// It did them.
    Done,
}

/// The machine's record of its work drive, in the Proofkin home: so another profile's setup
/// uses the same Dev Drive, and a setup that stopped goes on where it stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    /// The Dev Drive the setup made; none for one the machine had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drive: Option<Drive>,
    /// The work folder on it.
    work_dir: PathBuf,
    /// The caches it moves there, until their originals are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    caches: Vec<CacheMove>,
}

/// A Dev Drive the setup makes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drive {
    vhdx: PathBuf,
    size_gb: u64,
    letter: char,
    /// The scheduled task that mounts it.
    task: String,
    /// The task's [`MOUNT_VERSION`] when the setup made it: 0 for an earlier release's.
    #[serde(default)]
    task_version: u32,
    /// The setup tried the task, and it couldn't mount the drive.
    #[serde(default)]
    task_failed: bool,
    /// Its volume's own name, as Windows gave it once the drive was made or its task repaired:
    /// another volume may get its letter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volume: Option<String>,
}

/// A toolchain cache the setup moves, by its variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CacheMove {
    what: String,
    variable: String,
    from: PathBuf,
    to: PathBuf,
    /// Its variable points at `to` for the owner's account.
    #[serde(default)]
    switched: bool,
}

fn load_record(home: &Path) -> Result<Option<Record>> {
    let path = home.join(RECORD);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("reading {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn save_record(home: &Path, record: &Record) -> Result<()> {
    crate::store::write_atomic(&home.join(RECORD), &serde_json::to_vec_pretty(record)?)
}

/// What the setup would do on this machine.
#[derive(Default)]
struct Plan {
    /// Why it changes nothing, when it doesn't.
    nothing: Option<String>,
    steps: Vec<Step>,
    /// What stays as it is, and why.
    notes: Vec<String>,
    /// What to do once it is done.
    after: Vec<String>,
    /// The work folder it points the profile at, if it does.
    work_dir: Option<PathBuf>,
    /// Whether it moves the caches every agent on the machine uses.
    moves_caches: bool,
}

struct Step {
    /// What it does, in full.
    what: String,
    /// What it says as it starts.
    title: String,
    /// The commands it runs, as the owner reads them.
    commands: Vec<String>,
    action: Action,
}

enum Action {
    /// Makes a Dev Drive and its start-up task, or only the task again, elevated once, tries
    /// the task, and records it.
    MakeDrive {
        batch: Vec<Elevated>,
        record: Record,
    },
    /// Copies the profile's worktrees and clones beside their new places in `work_dir`, and
    /// compares the copies with them.
    CopyFolders { work_dir: PathBuf },
    /// Points the profile's work folder at `work_dir`: the copies take their places, and the
    /// originals go.
    SwitchFolders { work_dir: PathBuf },
    /// Copies the caches to their new places in `work_dir`, and compares them.
    CopyCaches {
        work_dir: PathBuf,
        caches: Vec<CacheMove>,
    },
    /// Points their variables, and the account's PATH as `path` moves it, at the copies.
    SwitchCaches {
        caches: Vec<CacheMove>,
        path: Option<PathMove>,
    },
    /// Removes the caches' originals; with `leftover`, those an earlier setup left, each only
    /// while its copy has all it holds.
    RemoveCaches {
        caches: Vec<CacheMove>,
        leftover: bool,
    },
    /// Makes `folders`, writes a [`NEVER_INDEX`] file in each of `markers`, and runs
    /// `commands`.
    Exclude {
        folders: Vec<PathBuf>,
        markers: Vec<PathBuf>,
        commands: Vec<OsCommand>,
    },
}

impl Action {
    /// The OS commands it runs, in order.
    fn os_commands(&self) -> Vec<OsCommand> {
        match self {
            Self::MakeDrive { batch, .. } => batch.iter().filter_map(Elevated::command).collect(),
            Self::SwitchCaches { caches, .. } => caches.iter().map(setx).collect(),
            Self::Exclude { commands, .. } => commands.clone(),
            _ => Vec::new(),
        }
    }
}

/// `proofkin setup work-drive --profile P` on this machine, asking at this terminal.
pub fn run(profile: &Profile, options: &Options) -> Result<Outcome> {
    let machine = SystemMachine::new();
    let mut out = |line: String| println!("{line}");
    setup(profile, options, &machine, &Terminal, &mut out)
}

/// The setup of `profile`'s work folders on `machine`, as `options` ask, answered by `owner`,
/// saying what it does to `out` (see the module's doc).
pub(crate) fn setup(
    profile: &Profile,
    options: &Options,
    machine: &dyn Machine,
    owner: &dyn Owner,
    out: &mut dyn FnMut(String),
) -> Result<Outcome> {
    let os = machine.facts().os();
    let home = profile
        .dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .context("the profile isn't in a profiles folder")?;
    let setup = Setup {
        profile,
        env: profile.work_dir_env(),
        home,
        machine,
        owner,
        options,
    };
    out(format!(
        "Work drive of profile {} on {}:",
        profile.name,
        os.name()
    ));
    if matches!(os, Os::Linux | Os::Other) {
        out(format!("  {}", elsewhere(os, &profile.name)));
        out(format!("  {ANTIVIRUS}"));
        out("Nothing changed.".to_owned());
        return Ok(Outcome::Nothing);
    }
    // Held until the setup is done: no agent starts with the profile meanwhile.
    let held = match options.dry_run {
        true => None,
        false => match profile.hold_instance()? {
            Some(held) => Some(held),
            None => bail!("{}", agent_running(&profile.name)),
        },
    };
    let running = options.dry_run && profile.is_running();
    let mut blocked = setup.why_not(running, false)?;
    if let (Some(why), false) = (&blocked, options.dry_run) {
        bail!("{why}");
    }
    let plan = match os {
        Os::Windows => setup.windows()?,
        Os::Wsl => setup.wsl()?,
        _ => setup.macos(),
    };
    if let Some(why) = &plan.nothing {
        out(format!("  {why}"));
        for note in &plan.notes {
            out(format!("  {note}"));
        }
        out("Nothing changed.".to_owned());
        return Ok(Outcome::Nothing);
    }
    if blocked.is_none() {
        blocked = setup.why_not(running, plan.moves_caches)?;
    }
    // Held, with the profile, until the setup is done: the other profiles whose shared folders
    // follow its clones, whose agents mustn't write in them once they are copied.
    let mut followers = crate::work_dir::Followers::default();
    if !options.dry_run {
        if let Some(why) = blocked {
            bail!("{why}");
        }
        if let Some(work_dir) = &plan.work_dir {
            followers = crate::work_dir::check_change(profile, work_dir, setup.env.as_deref())?;
        }
    }
    show(&plan, out);
    if options.dry_run {
        if let Some(why) = blocked {
            out(format!("Not now: {why}."));
        }
        out("Nothing changed: --dry-run only shows the steps.".to_owned());
        return Ok(Outcome::Shown);
    }
    if !owner.agrees("Go ahead with these steps?")? {
        out("Nothing changed.".to_owned());
        return Ok(Outcome::Declined);
    }
    setup.carry_out(&plan, &followers, out)?;
    drop(followers);
    drop(held);
    out("Done.".to_owned());
    for line in &plan.after {
        out(line.clone());
    }
    Ok(Outcome::Done)
}

fn agent_running(name: &str) -> String {
    format!(
        "profile '{name}''s agent is running: its tasks and checks work in its worktrees, clones \
         and toolchain caches. Stop it, run this setup, then start it again (a digital worker \
         stops with its owner's agent)"
    )
}

/// Why the setup changes nothing on `os`.
fn elsewhere(os: Os, profile: &str) -> String {
    match os {
        Os::Linux => format!(
            "On Linux, Proofkin changes nothing: what this setup fixes elsewhere doesn't slow \
             builds here (Defender's scans off a Dev Drive on Windows, WSL's /mnt/, Spotlight and \
             Time Machine on macOS). What can slow them on Linux is an endpoint agent's scans: \
             proofkin doctor --profile {profile} shows its share of the processors during the \
             profile's last checks."
        ),
        _ => "Proofkin has no work drive setup for this OS, so it changes nothing.".to_owned(),
    }
}

/// Shows `plan`'s steps and notes.
fn show(plan: &Plan, out: &mut dyn FnMut(String)) {
    out("Steps:".to_owned());
    for (number, step) in plan.steps.iter().enumerate() {
        out(format!("  {}. {}", number + 1, step.what));
        for command in &step.commands {
            out(format!("       {command}"));
        }
    }
    if !plan.notes.is_empty() {
        out("Notes:".to_owned());
        for note in &plan.notes {
            out(format!("  - {note}"));
        }
    }
}

/// `a`, `a and b`, `a, b and c`.
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `, 1.4 GiB` for a folder that holds something.
fn size_text(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        bytes => format!(", {}", gib(bytes)),
    }
}

/// What a copy did, for the owner.
fn copied_text(copied: &Copied) -> String {
    let mut text = format!(
        "  copied {} file{} ({}), and compared the copy with the original: the same",
        copied.files,
        if copied.files == 1 { "" } else { "s" },
        gib(copied.bytes)
    );
    if copied.kept > 0 {
        text += &match copied.kept {
            1 => "; 1 file was there already, from a setup that stopped".to_owned(),
            kept => format!("; {kept} files were there already, from a setup that stopped"),
        };
    }
    if copied.waits > 0 {
        text += &format!("; it paused {} times for the processors", copied.waits);
    }
    text
}

/// `base` with `parts` added: by this machine's rules for a path it has, else by `os`'s, as a
/// faked OS's paths read on any runner.
fn under(os: Os, base: &Path, parts: &[&str]) -> PathBuf {
    match base.is_absolute() {
        true => parts
            .iter()
            .fold(base.to_path_buf(), |path, part| path.join(part)),
        false => joined(os, base, parts),
    }
}

/// The folder that holds `path`: by this machine's rules for a path it has, else by `os`'s.
fn parent_of(os: Os, path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return path.parent().map(Path::to_path_buf);
    }
    let separators: &[char] = match os {
        Os::Windows => &['\\', '/'],
        _ => &['/'],
    };
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches(separators);
    let cut = trimmed.rfind(separators)?;
    let parent = &trimmed[..cut];
    Some(PathBuf::from(
        match parent.is_empty() || parent.ends_with(':') {
            true => &trimmed[..=cut],
            false => parent,
        },
    ))
}

/// Whether `path` is a Windows path from a drive's root, such as `D:\proofkin`.
fn windows_absolute(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    path.is_absolute()
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// Where a folder or file of the worktrees or clones is copied before it moves to `to`: beside
/// it, so the move is a rename.
fn staging(to: &Path) -> Result<PathBuf> {
    let name = to
        .file_name()
        .with_context(|| format!("{} has no name", to.display()))?;
    Ok(to.with_file_name(format!(".{}{STAGED}", name.to_string_lossy())))
}

/// Moves `from` to `to` for [`crate::work_dir::set_held`]: its copy, made and compared beside
/// `to`, takes `to`'s name, and `from` goes once the change is saved.
fn adopt(from: &Path, to: &Path) -> Result<How> {
    let staged = staging(to)?;
    ensure!(
        fs::symlink_metadata(&staged).is_ok(),
        "{} wasn't copied to {} yet: run the setup again",
        from.display(),
        staged.display()
    );
    crate::work_dir::rename(&staged, to)
        .with_context(|| format!("moving {} to {}", staged.display(), to.display()))?;
    Ok(How::Copied)
}

/// The places links in the copies of `moves` point at instead: each folder's new place for its
/// old one, as given and with its links followed.
fn links_of<'a>(moves: impl Iterator<Item = (&'a Path, &'a Path)>) -> Vec<(PathBuf, PathBuf)> {
    let mut links = Vec::new();
    for (from, to) in moves {
        let given = plain(from);
        if let Ok(real) = fs::canonicalize(from).map(|real| plain(&real))
            && real != given
        {
            links.push((real, to.to_path_buf()));
        }
        links.push((given, to.to_path_buf()));
    }
    links
}

/// The command that points `cache`'s variable at its new place for the owner's account.
fn setx(cache: &CacheMove) -> OsCommand {
    OsCommand::new("setx", &[&cache.variable, &cache.to.to_string_lossy()])
}

/// The account's own PATH, as the registry keeps it (`HKCU\Environment`'s `Path`), read and
/// written through the registry API as Unicode, never through a tool's text, which a console's
/// code page would change: whether its variables expand (`REG_EXPAND_SZ`; else `REG_SZ`), and
/// its text, with them unexpanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPath {
    pub expand: bool,
    pub value: String,
}

impl AccountPath {
    /// How the owner reads a change to it.
    fn line(&self) -> String {
        let kind = match self.expand {
            true => "REG_EXPAND_SZ",
            false => "REG_SZ",
        };
        format!(r"set PATH in HKCU\Environment ({kind}) to: {}", self.value)
    }
}

/// Where the account's PATH has `old` and gets `new` (CARGO_HOME's `bin` folders).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathMove {
    old: PathBuf,
    new: PathBuf,
}

/// `text` with each `%NAME%` that `facts` has a variable for replaced by its value.
fn expand(facts: &dyn OsFacts, text: &str) -> String {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            break;
        };
        match facts.var(&after[..end]).filter(|_| end > 0) {
            Some(value) => {
                expanded += &rest[..start];
                expanded += &value;
                rest = &after[end + 1..];
            }
            None => {
                expanded += &rest[..=start];
                rest = after;
            }
        }
    }
    expanded + rest
}

/// The owner's PATH `value` with `old` replaced by `new`, or `new` added where `old` isn't in
/// it and `new` isn't either. Its entries are compared with their variables expanded, in any
/// case and either slash, without a separator at their end.
fn new_path(facts: &dyn OsFacts, value: &str, old: &Path, new: &Path) -> String {
    let key = |entry: &str| {
        expand(facts, entry)
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let new_text = new.to_string_lossy().into_owned();
    let (old_key, new_key) = (key(&old.to_string_lossy()), key(&new_text));
    let entries: Vec<&str> = match value.is_empty() {
        true => Vec::new(),
        false => value.split(';').collect(),
    };
    let mut placed = entries.iter().any(|&entry| key(entry) == new_key);
    let mut path: Vec<String> = Vec::new();
    for entry in entries {
        if key(entry) == old_key {
            if !placed {
                path.push(new_text.clone());
                placed = true;
            }
            continue;
        }
        path.push(entry.to_owned());
    }
    if !placed {
        match path.last().map(String::as_str) {
            // A PATH that ends in `;` keeps it.
            Some("") => {
                let at = path.len() - 1;
                path.insert(at, new_text);
            }
            _ => path.push(new_text),
        }
    }
    path.join(";")
}

/// The account's PATH with `moving.new` in place of `moving.old`: its own PATH as the registry
/// keeps it, changed by [`new_path`]; none there is an empty one. Refused when it can't be read
/// as text: the PATH it wrote would lose the entries of the one there.
fn path_change(machine: &dyn Machine, moving: &PathMove) -> Result<AccountPath> {
    let (old, new) = (&moving.old, &moving.new);
    let now = machine.account_path().map_err(|why| {
        anyhow!(
            "couldn't read your account's PATH as text ({why}), to put {} on it in place of {}: \
             nothing changed",
            new.display(),
            old.display()
        )
    })?;
    let now = now.unwrap_or(AccountPath {
        expand: true,
        value: String::new(),
    });
    Ok(AccountPath {
        value: new_path(machine.facts(), &now.value, old, new),
        ..now
    })
}

/// The elevated steps that make `drive` and the task that mounts it, and try the task.
fn drive_batch(drive: &Drive) -> Result<Vec<Elevated>> {
    let vhdx = drive.vhdx.to_string_lossy();
    let letter = drive.letter;
    let script = format!(
        "create vdisk file=\"{vhdx}\" maximum={} type=expandable\r\n\
         select vdisk file=\"{vhdx}\"\r\n\
         attach vdisk\r\n\
         convert gpt\r\n\
         create partition primary\r\n\
         assign letter={letter}\r\n\
         exit\r\n",
        drive.size_gb * 1024
    );
    let volume = format!("{letter}:");
    let make = [
        Elevated::Diskpart {
            folder: file_folder(drive)?,
            script,
        },
        Elevated::CheckDrive {
            vhdx: drive.vhdx.clone(),
            letter,
        },
        Elevated::Run(
            OsCommand::new(
                "format",
                &[&volume, "/DevDrv", "/Q", &format!("/V:{LABEL}")],
            )
            .reading("Y\r\n"),
        ),
        Elevated::Run(OsCommand::new("fsutil", &["devdrv", "trust", &volume])),
    ];
    let mut batch = task_batch(drive, true)?;
    batch.splice(1..1, make);
    Ok(batch)
}

/// The elevated steps that make the task that mounts `drive` and try it, with the drive
/// detached first if `detach`: the folder of its file is made, or checked to be the
/// administrators', as SYSTEM mounts what is in it.
fn task_batch(drive: &Drive, detach: bool) -> Result<Vec<Elevated>> {
    Ok(vec![
        Elevated::MakeFolder(file_folder(drive)?),
        Elevated::MakeTask(drive.clone()),
        Elevated::TryTask {
            drive: drive.clone(),
            detach,
        },
    ])
}

/// The folder that holds `drive`'s file.
fn file_folder(drive: &Drive) -> Result<PathBuf> {
    parent_of(Os::Windows, &drive.vhdx).context("the Dev Drive's file has no folder")
}

/// `text` as a PowerShell string in single quotes: each character PowerShell ends such a string
/// with (`'`, and the typographic `‘`, `’`, `‚` and `‛`) doubled, so the string holds the text
/// as it is and nothing after it runs.
fn single_quoted(text: &str) -> String {
    let mut quoted = String::from('\'');
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// Characters the Dev Drive's file can't have in its path, beside control characters: those
/// Windows refuses in a name, the quote that ends diskpart's name of it, and `%`, which the
/// start-up task would read as a variable.
const VHDX_REFUSED: &[char] = &['"', '<', '>', '|', '?', '*', '%'];

/// What `path`, the Dev Drive's file, has that its place in diskpart's
/// script and the start-up task's command can't take, if anything: a control character (such as
/// a line break, which would start a command of diskpart's own), a character of
/// [`VHDX_REFUSED`], or a name that isn't Unicode.
fn refused_in_path(path: &Path) -> Option<String> {
    let Some(text) = path.to_str() else {
        return Some("a name that isn't Unicode".to_owned());
    };
    let found = text
        .chars()
        .find(|c| c.is_control() || VHDX_REFUSED.contains(c))?;
    Some(match found.is_control() {
        true => "a control character, such as a line break,".to_owned(),
        false => format!("{found:?}"),
    })
}

/// Whether `vhdx` names a `.vhdx` file by its absolute path.
fn vhdx_file(vhdx: &Path) -> bool {
    windows_absolute(vhdx)
        && vhdx
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("vhdx"))
}

/// `batch` as the elevated process takes it on its command line (see [`run_elevated_batch`]).
pub fn encode_batch(batch: &[Elevated]) -> Result<String> {
    Ok(data_encoding::BASE64URL_NOPAD.encode(&serde_json::to_vec(batch)?))
}

fn decode_batch(text: &str) -> Result<Vec<Elevated>> {
    let bytes = data_encoding::BASE64URL_NOPAD
        .decode(text.trim().as_bytes())
        .context("the elevated steps aren't readable")?;
    serde_json::from_slice(&bytes).context("the elevated steps aren't readable")
}

/// Refuses a batch that isn't exactly the steps [`drive_batch`] builds for a Dev Drive the
/// setup may make, or [`task_batch`] for its task: the elevated process makes, formats and
/// trusts that drive, makes the task that only mounts it and tries it, and runs nothing else,
/// nothing that changes antivirus settings least of all.
fn check_batch(batch: &[Elevated]) -> Result<()> {
    const ONLY: &str = "the elevated process runs only the steps that make the setup's Dev Drive \
        and its start-up task, as the setup builds them";
    let Some(Elevated::TryTask { drive, detach }) = batch.last() else {
        bail!("{ONLY}: these aren't");
    };
    if let Some(refused) = refused_in_path(&drive.vhdx) {
        bail!("{ONLY}: {} has {refused} in it", drive.vhdx.display());
    }
    let ours = vhdx_file(&drive.vhdx)
        && ('D'..='Z').contains(&drive.letter)
        && drive.task == MOUNT_TASK
        && (batch == task_batch(drive, *detach)?
            || drive.size_gb >= MIN_SIZE_GB && batch == drive_batch(drive)?);
    ensure!(ours, "{ONLY}: these aren't");
    Ok(())
}

/// What one elevated step said.
#[derive(Debug, Serialize, Deserialize)]
struct Reported {
    step: String,
    done: bool,
    said: String,
}

/// The hidden `proofkin setup work-drive-elevated`, in the elevated process that
/// [`Machine::run_elevated`] starts: does `encoded`'s steps in order until one fails, showing
/// each, and writes what each said to `report`. Whether it did them all.
pub fn run_elevated_batch(encoded: &str, report: &Path) -> Result<bool> {
    let batch = decode_batch(encoded)?;
    let windows =
        system::windows_folder().context("only Windows runs the setup's steps elevated")?;
    run_batch(&batch, report, &mut |item| match item {
        Elevated::MakeFolder(path) => system::make_private_folder(path).map(|()| String::new()),
        Elevated::Diskpart { folder, script } => system::diskpart(folder, script),
        Elevated::CheckDrive { vhdx, letter } => system::check_drive(&windows, vhdx, *letter),
        Elevated::MakeTask(drive) => system::make_task(&windows, drive),
        Elevated::TryTask { drive, detach } => {
            try_task(&system::SystemTrial(&windows), drive, *detach)
        }
        Elevated::Run(command) => system::run_said(command),
    })
}

/// [`run_elevated_batch`]'s steps (see [`check_batch`]), each done by `run`: what it said, or
/// why it failed.
fn run_batch(
    batch: &[Elevated],
    report: &Path,
    run: &mut dyn FnMut(&Elevated) -> Result<String, String>,
) -> Result<bool> {
    check_batch(batch)?;
    // A new file, opened before any step runs: never one, or a link, that was there before.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(report)
        .with_context(|| format!("writing {}", report.display()))?;
    let mut reported = Vec::new();
    for item in batch {
        let step = item.lines().remove(0);
        println!("{step}");
        let result = run(item);
        let done = result.is_ok();
        let said = result.unwrap_or_else(|said| said);
        if !said.trim().is_empty() {
            println!("{}", said.trim_end());
        }
        let step = step.trim_end_matches(", reading:").to_owned();
        reported.push(Reported { step, done, said });
        if !done {
            break;
        }
    }
    let all = reported.len() == batch.len() && reported.iter().all(|step| step.done);
    file.write_all(&serde_json::to_vec(&reported)?)
        .with_context(|| format!("writing {}", report.display()))?;
    Ok(all)
}

/// What the elevated steps said, as [`run_elevated_batch`] wrote it to `path`.
pub fn read_report(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let reported: Vec<Reported> =
        serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))?;
    let one_line = |said: &str| {
        let line = said
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        match line.char_indices().nth(300) {
            Some((cut, _)) => format!("{}…", &line[..cut]),
            None => line,
        }
    };
    Ok(reported
        .iter()
        .map(|step| match (step.done, one_line(&step.said)) {
            (true, said) if said.is_empty() => format!("{}: done", step.step),
            (true, said) => format!("{}: done ({said})", step.step),
            (false, said) => format!("{} failed: {said}", step.step),
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The setup of one profile on one machine.
struct Setup<'a> {
    profile: &'a Profile,
    /// `PROOFKIN_WORK_DIR`, where it applies to the profile.
    env: Option<OsString>,
    /// The Proofkin home, which keeps the machine's [`Record`].
    home: PathBuf,
    machine: &'a dyn Machine,
    owner: &'a dyn Owner,
    options: &'a Options,
}

impl Setup<'_> {
    /// The profile's worktrees and clones, where it keeps them now.
    fn folders(&self) -> (PathBuf, PathBuf) {
        let env = self.env.as_deref();
        (
            self.profile.worktrees_dir_with(env),
            self.profile.repos_dir_with(env),
        )
    }

    /// Why the setup can't run now, if it can't: the profile's agent runs, a `proofkin join`
    /// of it didn't finish, a task or check works in one of its worktrees, or, when it moves
    /// the caches every agent on the machine uses, another agent, a task or a check runs here.
    fn why_not(&self, agent_running: bool, moves_caches: bool) -> Result<Option<String>> {
        let name = &self.profile.name;
        if agent_running {
            return Ok(Some(self::agent_running(name)));
        }
        if self.profile.dir.join(crate::join::PENDING_FILE).exists() {
            return Ok(Some(format!(
                "a proofkin join of profile '{name}' didn't finish: run that proofkin join \
                 command again to finish it, then this setup"
            )));
        }
        let mut dirs = vec![
            self.profile.worktrees_dir_with(self.env.as_deref()),
            self.profile.default_work_folder(WORKTREES),
        ];
        dirs.dedup();
        for dir in dirs {
            if let Some(busy) = numbered_worktrees(&dir)
                .into_iter()
                .find(NumberedWorktree::in_use)
            {
                return Ok(Some(format!(
                    "a task or check works in profile '{name}''s worktree {} ({}) now: run the \
                     setup once it is done",
                    busy.name,
                    busy.checkout.display()
                )));
            }
        }
        if !moves_caches {
            return Ok(None);
        }
        if let Some(root) = self.profile.dir.parent() {
            for other in Profile::list_in(root) {
                if other != *name && Profile::open_in(root, &other)?.is_running() {
                    return Ok(Some(format!(
                        "profile '{other}''s agent runs on this machine, and its checks use the \
                         toolchain caches this setup moves: stop it until the setup is done"
                    )));
                }
            }
        }
        let (tasks, checks) = crate::check_slots::running(&self.home)?;
        if tasks + checks > 0 {
            return Ok(Some(format!(
                "{tasks} task(s) and {checks} check(s) run on this machine now, and use the \
                 toolchain caches this setup moves: run it once they are done"
            )));
        }
        Ok(None)
    }

    /// Windows: the work folders go to a Dev Drive, made unless the machine has one.
    fn windows(&self) -> Result<Plan> {
        let facts = self.machine.facts();
        let name = &self.profile.name;
        let mut plan = Plan::default();
        plan.notes.push(format!(
            "{ANTIVIRUS} On a Dev Drive, Defender scans in performance mode, after each write."
        ));
        let record = load_record(&self.home)?;
        if let Some(record) = &record
            && let Some(drive) = &record.drive
        {
            let root = self.machine.drive_root(drive.letter);
            let there = mounted(facts, drive, &root, root.is_dir());
            // To a drive `--to` names, the setup moves without one that isn't there.
            let leaves = !there && self.options.to.is_some();
            let problems = match leaves {
                true => Vec::new(),
                false => problems(facts, drive, there),
            };
            if !problems.is_empty() {
                plan.steps.push(repair_step(record, drive, &problems)?);
            }
            if !there && !leaves {
                plan.after.push(format!(
                    "Run this setup again, to check the work folders on {}:.",
                    drive.letter
                ));
                return Ok(plan);
            }
        }
        let not = match dev_drives_allowed(facts.run("fsutil", &["devdrv", "query"])) {
            Allowed::Yes => None,
            Allowed::No(said) => Some(format!(
                "Dev Drives aren't allowed on this machine ({said}), so the work folders can't \
                 move to one: ask its administrators to allow them, then run this again."
            )),
            Allowed::Unsupported => Some(
                "this Windows has no Dev Drives (they came with Windows 11 22H2), so the work \
                 folders can't move to one."
                    .to_owned(),
            ),
            Allowed::Unknown(said) => Some(format!(
                "couldn't tell whether this machine allows Dev Drives: fsutil devdrv query said \
                 {said:?}."
            )),
        };
        if let Some(why) = not {
            match plan.steps.is_empty() {
                true => plan.nothing = Some(why),
                false => plan.notes.push(why),
            }
            return Ok(plan);
        }
        let (worktrees, clones) = self.folders();
        let found = work_folders(facts, &worktrees, &clones);
        // On the volume of the work folder an earlier setup made or chose, a Dev Drive Windows
        // trusts: unelevated, fsutil can't open a volume on most machines, so it can't tell.
        let work_volume = record
            .as_ref()
            .and_then(|record| volume_of(facts, &record.work_dir));
        let placed = |path: &Path| {
            on_trusted_dev_drive(facts, path)
                || work_volume.as_ref().is_some_and(|work| {
                    volume_of(facts, path).is_some_and(|volume| {
                        volume.root.to_string_lossy().to_lowercase()
                            == work.root.to_string_lossy().to_lowercase()
                    })
                })
        };
        let folders_off = !placed(&worktrees) || !placed(&clones);
        // Caches an earlier setup pointed elsewhere, whose originals are left: only they go.
        let leftover: Vec<CacheMove> = record
            .iter()
            .flat_map(|record| &record.caches)
            .filter(|cache| cache.switched && fs::symlink_metadata(&cache.from).is_ok())
            .cloned()
            .collect();
        let mut caches = Vec::new();
        for folder in found.iter().skip(2) {
            let left = leftover.iter().any(|cache| cache.what == folder.what);
            if left || placed(&folder.path) {
                continue;
            }
            match CACHES.iter().find(|(what, ..)| *what == folder.what) {
                Some(&(_, variable, folder_name)) => caches.push((folder, variable, folder_name)),
                None => plan.notes.push(format!(
                    "{} ({}) stays where it is: no variable moves it; move it to the Dev Drive \
                     by its own setting.",
                    folder.what,
                    folder.path.display()
                )),
            }
        }
        if !folders_off && caches.is_empty() && leftover.is_empty() {
            plan.nothing = plan.steps.is_empty().then(|| {
                "the worktrees, clones and toolchain caches are on Dev Drives Windows trusts \
                 already: nothing to do."
                    .to_owned()
            });
            return Ok(plan);
        }
        // Refused before it asks anything, when the caches it moves are in use.
        if !self.options.dry_run
            && !caches.is_empty()
            && let Some(why) = self.why_not(false, true)?
        {
            bail!("{why}");
        }
        let sizes = (folder_size(&worktrees), folder_size(&clones));
        let cache_sizes: Vec<u64> = caches.iter().map(|(f, ..)| folder_size(&f.path)).collect();
        let mut bytes: u64 = cache_sizes.iter().sum();
        if folders_off {
            bytes += sizes.0 + sizes.1;
        }
        let (work_dir, drive) = self.windows_target(record.as_ref(), folders_off, bytes)?;
        if facts.real_path(&work_dir).is_none() {
            plan.notes.push(format!(
                "The setup makes the work folder {} so that only your account, SYSTEM and \
                 administrators may use it, as your account's own folders are: no other account \
                 on this machine can change what runs from it.",
                work_dir.display()
            ));
        }
        if let Some(drive) = drive {
            let batch = drive_batch(&drive)?;
            plan.steps.push(Step {
                what: format!(
                    "Make a Dev Drive: {}, a VHDX that grows as it fills, to at most {} GB, \
                     formatted as a Dev Drive (ReFS) that Windows trusts, as {}:; and a scheduled \
                     task, {}, that does nothing but mount it when Windows starts and when \
                     someone signs in, tried once with the drive detached. Both need elevation: \
                     Windows asks once.",
                    drive.vhdx.display(),
                    drive.size_gb,
                    drive.letter,
                    drive.task
                ),
                title: "make the Dev Drive and its start-up task (Windows asks for elevation)"
                    .to_owned(),
                commands: batch.iter().flat_map(Elevated::lines).collect(),
                action: Action::MakeDrive {
                    batch,
                    record: Record {
                        drive: Some(drive),
                        work_dir: work_dir.clone(),
                        caches: Vec::new(),
                    },
                },
            });
        }
        if folders_off {
            self.folder_steps(&mut plan, Os::Windows, &work_dir, sizes);
        }
        let mut moves: Vec<CacheMove> = Vec::new();
        let mut move_sizes: Vec<u64> = Vec::new();
        for (&(folder, variable, folder_name), bytes) in caches.iter().zip(&cache_sizes) {
            let to = under(Os::Windows, &work_dir, &["caches", folder_name]);
            // Never copied onto itself, nor its original removed with its copy in it.
            if overlap(facts, &folder.path, &to) {
                plan.notes.push(format!(
                    "{} ({}) stays where it is: it is, holds or is in its place in the work \
                     folder, {}.",
                    folder.what,
                    folder.path.display(),
                    to.display()
                ));
                continue;
            }
            moves.push(CacheMove {
                what: folder.what.clone(),
                variable: variable.to_owned(),
                from: folder.path.clone(),
                to,
                switched: false,
            });
            move_sizes.push(*bytes);
        }
        if !moves.is_empty() {
            let path = moves
                .iter()
                .find(|cache| cache.variable == "CARGO_HOME")
                .map(|cargo| PathMove {
                    old: under(Os::Windows, &cargo.from, &["bin"]),
                    new: under(Os::Windows, &cargo.to, &["bin"]),
                });
            let copies: Vec<String> = moves
                .iter()
                .zip(&move_sizes)
                .map(|(cache, bytes)| {
                    format!(
                        "{} ({}{}) to {}",
                        cache.what,
                        cache.from.display(),
                        size_text(*bytes),
                        cache.to.display()
                    )
                })
                .collect();
            plan.steps.push(Step {
                what: format!(
                    "Copy {} gently, as above, and compare each copy with its original.",
                    listed(&copies)
                ),
                title: "copy the toolchain caches".to_owned(),
                commands: Vec::new(),
                action: Action::CopyCaches {
                    work_dir: work_dir.clone(),
                    caches: moves.clone(),
                },
            });
            let variables: Vec<String> = moves.iter().map(|c| c.variable.clone()).collect();
            // The PATH as it reads now; it is read again just before it is written.
            let path_now = path
                .as_ref()
                .map(|moving| path_change(self.machine, moving))
                .transpose()?;
            let action = Action::SwitchCaches {
                caches: moves.clone(),
                path: path.clone(),
            };
            let commands = path_now
                .iter()
                .map(AccountPath::line)
                .chain(action.os_commands().iter().flat_map(OsCommand::lines))
                .collect();
            plan.steps.push(Step {
                what: format!(
                    "Point {} at the copies for your account{}:",
                    listed(&variables),
                    match &path {
                        Some(PathMove { old, new }) => format!(
                            ", and PATH at {} in place of {}, through the registry, keeping \
                             every other entry as it is",
                            new.display(),
                            old.display()
                        ),
                        None => String::new(),
                    }
                ),
                title: "point the caches' variables at the copies".to_owned(),
                commands,
                action,
            });
            plan.steps.push(remove_step(moves, false));
            plan.moves_caches = true;
            plan.notes.push(
                "Close the terminals and editors that run these toolchains until the setup is \
                 done: they use the old folders."
                    .to_owned(),
            );
            plan.after.push(
                "Open a new terminal, or sign out and in, so programs see the caches' variables \
                 and PATH as they are now."
                    .to_owned(),
            );
        }
        if !leftover.is_empty() {
            plan.steps.push(remove_step(leftover, true));
        }
        if plan.steps.is_empty() {
            plan.nothing = Some(
                "the worktrees, clones and toolchain caches are where they should be already: \
                 nothing to do."
                    .to_owned(),
            );
            return Ok(plan);
        }
        plan.after.push(format!(
            "Check the work folders with: proofkin doctor --profile {name}"
        ));
        plan.work_dir = folders_off.then_some(work_dir);
        Ok(plan)
    }

    /// The work folder on a Dev Drive: the one `--to` names, else the one the machine's record
    /// has, else the profile's own when its worktrees and clones are on a Dev Drive already
    /// (not `folders_off`), else one on a Dev Drive to make (none: the machine has it). One
    /// the machine has must have room for the `bytes` that move there.
    fn windows_target(
        &self,
        record: Option<&Record>,
        folders_off: bool,
        bytes: u64,
    ) -> Result<(PathBuf, Option<Drive>)> {
        let facts = self.machine.facts();
        let has = |work_dir: PathBuf| -> Result<(PathBuf, Option<Drive>)> {
            if let Some(free) = self.machine.free_space(&work_dir) {
                ensure!(
                    free >= bytes.saturating_add(bytes / 10),
                    "{} has {} free, and the folders that would move there take {}: free some \
                     room first",
                    work_dir.display(),
                    gib(free),
                    gib(bytes)
                );
            }
            Ok((work_dir, None))
        };
        if let Some(to) = &self.options.to {
            ensure!(
                windows_absolute(to),
                "the work folder must be an absolute path on a drive, such as D:\\{WORK_FOLDER}; \
                 {} isn't one",
                to.display()
            );
            match trusted_dev_drive(facts, to) {
                Ok(true) => {}
                Ok(false) => bail!(
                    "{} isn't on a Dev Drive Windows trusts: name a folder on one, or leave out \
                     --to and the setup makes one",
                    to.display()
                ),
                Err(said) => bail!(
                    "couldn't tell whether {} is on a Dev Drive Windows trusts ({said}; fsutil \
                     can't open a volume without elevation on most machines): run this setup \
                     from an elevated prompt to use it, or leave out --to and the setup makes a \
                     Dev Drive",
                    to.display()
                ),
            }
            return has(to.clone());
        }
        if let Some(record) = record {
            return has(record.work_dir.clone());
        }
        if !folders_off && let Some(own) = self.profile.work_dir_with(self.env.as_deref()) {
            return has(own.path);
        }
        let drive = self.drive_choices(bytes)?;
        let root = self.machine.drive_root(drive.letter);
        Ok((under(Os::Windows, &root, &[WORK_FOLDER]), Some(drive)))
    }

    /// The Dev Drive to make: where its file goes and how large it may grow, as the owner
    /// says (or `--vhdx`, `--size`, or the defaults with `--dry-run`), and a free letter.
    fn drive_choices(&self, bytes: u64) -> Result<Drive> {
        let facts = self.machine.facts();
        let options = self.options;
        let data = facts
            .var("ProgramData")
            .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
        let default = under(Os::Windows, &data, &["Proofkin", "work-drive.vhdx"]);
        let vhdx = match (&options.vhdx, options.dry_run) {
            (Some(vhdx), _) => vhdx.clone(),
            (None, true) => default.clone(),
            (None, false) => PathBuf::from(self.owner.ask(
                "Where should the Dev Drive's file go? It is a VHDX that grows as it fills.",
                &default.to_string_lossy(),
            )?),
        };
        ensure!(
            vhdx_file(&vhdx),
            "the Dev Drive's file must be a .vhdx file by its absolute path, such as {}; {} isn't \
             one",
            default.display(),
            vhdx.display()
        );
        if let Some(refused) = refused_in_path(&vhdx) {
            bail!(
                "the Dev Drive's file can't have {refused} in its path, which diskpart and the \
                 start-up task read: {vhdx:?}"
            );
        }
        ensure!(
            facts.real_path(&vhdx).is_none(),
            "{} is there already: pick another place for the Dev Drive's file, or remove that one",
            vhdx.display()
        );
        let size_gb = match (options.size_gb, options.dry_run) {
            (Some(size), _) => size,
            (None, true) => DEFAULT_SIZE_GB,
            (None, false) => {
                let answer = self.owner.ask(
                    &format!("How large may it grow, in GB (at least {MIN_SIZE_GB})?"),
                    &DEFAULT_SIZE_GB.to_string(),
                )?;
                answer
                    .trim()
                    .parse()
                    .with_context(|| format!("{answer:?} isn't a whole number of GB"))?
            }
        };
        ensure!(
            size_gb >= MIN_SIZE_GB,
            "a Dev Drive is at least {MIN_SIZE_GB} GB: {size_gb} GB is too small"
        );
        let needed = bytes.saturating_add(bytes / 10).saturating_add(GIB);
        ensure!(
            size_gb.saturating_mul(GIB) >= needed,
            "the folders it would hold take {}: make it at least {} GB",
            gib(bytes),
            needed.div_ceil(GIB)
        );
        if let Some(folder) = parent_of(Os::Windows, &vhdx)
            && let Some(free) = self.machine.free_space(&folder)
        {
            ensure!(
                free >= needed,
                "{} has {} free, and the folders the Dev Drive would hold take {}: pick a place \
                 with more room for its file",
                folder.display(),
                gib(free),
                gib(bytes)
            );
        }
        let letter =
            self.machine.free_letters().into_iter().max().context(
                "no drive letter is free for the Dev Drive: free one, then run this again",
            )?;
        Ok(Drive {
            vhdx,
            size_gb,
            letter,
            task: MOUNT_TASK.to_owned(),
            task_version: MOUNT_VERSION,
            task_failed: false,
            volume: None,
        })
    }

    /// The steps that move the profile's worktrees and clones, of `sizes`, to `work_dir`.
    fn folder_steps(&self, plan: &mut Plan, os: Os, work_dir: &Path, sizes: (u64, u64)) {
        let name = &self.profile.name;
        let (worktrees, clones) = self.folders();
        let new_worktrees = under(os, work_dir, &[WORKTREES, name]);
        let new_clones = under(os, work_dir, &[REPOS, name]);
        plan.steps.push(Step {
            what: format!(
                "Copy the worktrees ({}{}) and the clones ({}{}) beside their new places in {}, \
                 gently: one thread at low priority, pausing while the processors are \
                 {BUSY_PERCENT}% busy or more; then compare each copy with its original, byte by \
                 byte.",
                worktrees.display(),
                size_text(sizes.0),
                clones.display(),
                size_text(sizes.1),
                work_dir.display()
            ),
            title: "copy the worktrees and clones".to_owned(),
            commands: Vec::new(),
            action: Action::CopyFolders {
                work_dir: work_dir.to_path_buf(),
            },
        });
        plan.steps.push(Step {
            what: format!(
                "Point profile {name}'s work folder at {}, as proofkin profile set work-dir does: \
                 its worktrees go to {} and its clones to {}, its shared folders and linked \
                 repositories follow, git's links to its worktrees are repaired, and the \
                 originals are removed, following no link.",
                work_dir.display(),
                new_worktrees.display(),
                new_clones.display()
            ),
            title: format!("point the work folder at {}", work_dir.display()),
            commands: Vec::new(),
            action: Action::SwitchFolders {
                work_dir: work_dir.to_path_buf(),
            },
        });
    }

    /// WSL: the worktrees and clones go to the distribution's own file system.
    fn wsl(&self) -> Result<Plan> {
        let facts = self.machine.facts();
        let mut plan = Plan::default();
        plan.notes.push(ANTIVIRUS.to_owned());
        let (worktrees, clones) = self.folders();
        let found = work_folders(facts, &worktrees, &clones);
        for folder in found
            .iter()
            .skip(2)
            .filter(|folder| on_windows_file_system(facts, &folder.path))
        {
            let how = match CACHES.iter().find(|(what, ..)| *what == folder.what) {
                Some((_, variable, _)) => format!(
                    "set {variable} to a folder on the distribution's own file system where your \
                     shell sets its variables, and move it there"
                ),
                None => "move it to the distribution's own file system".to_owned(),
            };
            plan.notes.push(format!(
                "{} ({}) is under /mnt/ too, and stays: {how}.",
                folder.what,
                folder.path.display()
            ));
        }
        if !on_windows_file_system(facts, &worktrees) && !on_windows_file_system(facts, &clones) {
            plan.nothing = Some(
                "the worktrees and clones are on the distribution's own file system already: \
                 nothing to move."
                    .to_owned(),
            );
            return Ok(plan);
        }
        let work_dir = self.wsl_target()?;
        ensure!(
            !on_windows_file_system(facts, &work_dir),
            "{} is under /mnt/, on Windows' file system: name a folder on the distribution's own",
            work_dir.display()
        );
        let sizes = (folder_size(&worktrees), folder_size(&clones));
        let bytes = sizes.0 + sizes.1;
        if let Some(free) = self.machine.free_space(&work_dir) {
            ensure!(
                free >= bytes.saturating_add(bytes / 10),
                "{} has {} free, and the worktrees and clones take {}: free some room first",
                work_dir.display(),
                gib(free),
                gib(bytes)
            );
        }
        self.folder_steps(&mut plan, Os::Wsl, &work_dir, sizes);
        plan.after.push(format!(
            "Check the work folders with: proofkin doctor --profile {}",
            self.profile.name
        ));
        plan.work_dir = Some(work_dir);
        Ok(plan)
    }

    /// The work folder on WSL's own file system: `--to`'s, else the owner's answer (with
    /// `--dry-run` the default), by default `~/proofkin-work` unless home is under /mnt/ too.
    fn wsl_target(&self) -> Result<PathBuf> {
        let facts = self.machine.facts();
        let default = facts
            .var("HOME")
            .map(PathBuf::from)
            .filter(|home| !on_windows_file_system(facts, home))
            .map(|home| under(Os::Wsl, &home, &[WSL_FOLDER]));
        let chosen = match (&self.options.to, default, self.options.dry_run) {
            (Some(to), ..) => to.clone(),
            (None, Some(default), true) => default,
            (None, Some(default), false) => PathBuf::from(self.owner.ask(
                "Which folder on the distribution's own file system should hold them?",
                &default.to_string_lossy(),
            )?),
            (None, None, _) => bail!(
                "your home folder is under /mnt/ too: name a folder on the distribution's own \
                 file system with --to, such as /home/you/{WSL_FOLDER}"
            ),
        };
        ensure!(
            chosen.to_string_lossy().starts_with('/'),
            "the work folder must be an absolute path, such as /home/you/{WSL_FOLDER}; {} isn't \
             one",
            chosen.display()
        );
        Ok(chosen)
    }

    /// macOS: Spotlight and Time Machine leave the work folders out.
    fn macos(&self) -> Plan {
        let facts = self.machine.facts();
        let mut plan = Plan::default();
        plan.notes.push(ANTIVIRUS.to_owned());
        let (worktrees, clones) = self.folders();
        let found = work_folders(facts, &worktrees, &clones);
        let (mut spotlight, mut time_machine) = (Vec::new(), Vec::new());
        for folder in &found {
            let named = format!("{} ({})", folder.what, folder.path.display());
            match spotlight_indexes(facts, &folder.path) {
                Some(true) => spotlight.push((folder.path.clone(), named.clone())),
                Some(false) => {}
                None => plan.notes.push(format!(
                    "couldn't tell whether Spotlight indexes {named}: mdutil didn't say"
                )),
            }
            match time_machine_backs_up(facts, &folder.path) {
                Some(true) => time_machine.push((folder.path.clone(), named)),
                Some(false) => {}
                None => plan.notes.push(format!(
                    "couldn't tell whether Time Machine backs up {named}: tmutil didn't say"
                )),
            }
        }
        if spotlight.is_empty() && time_machine.is_empty() {
            plan.nothing = Some(
                "Spotlight and Time Machine leave the work folders out already: nothing to do."
                    .to_owned(),
            );
            return plan;
        }
        if !spotlight.is_empty() {
            let (paths, named): (Vec<PathBuf>, Vec<String>) = spotlight.into_iter().unzip();
            plan.steps.push(Step {
                what: format!(
                    "Keep Spotlight out of {}: a {NEVER_INDEX} file in each, the mark proofkin \
                     doctor checks.",
                    listed(&named)
                ),
                title: "keep Spotlight out".to_owned(),
                commands: paths
                    .iter()
                    .map(|path| {
                        let file = under(Os::MacOs, path, &[NEVER_INDEX]);
                        format!("write {}", file.display())
                    })
                    .collect(),
                action: Action::Exclude {
                    folders: paths.clone(),
                    markers: paths,
                    commands: Vec::new(),
                },
            });
            plan.notes.push(
                "If Spotlight still indexes them, add them in System Settings › Spotlight › \
                 Search Privacy."
                    .to_owned(),
            );
        }
        if !time_machine.is_empty() {
            let (paths, named): (Vec<PathBuf>, Vec<String>) = time_machine.into_iter().unzip();
            let texts: Vec<String> = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            let mut args = vec!["addexclusion"];
            args.extend(texts.iter().map(String::as_str));
            let command = OsCommand::new("tmutil", &args);
            plan.steps.push(Step {
                what: format!(
                    "Keep Time Machine out of {}: tmutil addexclusion, which keeps each out \
                     wherever it moves, and needs no administrator.",
                    listed(&named)
                ),
                title: "keep Time Machine out".to_owned(),
                commands: command.lines(),
                action: Action::Exclude {
                    folders: paths,
                    markers: Vec::new(),
                    commands: vec![command],
                },
            });
        }
        plan.after.push(format!(
            "Check the work folders with: proofkin doctor --profile {}",
            self.profile.name
        ));
        plan
    }

    /// Does `plan`'s steps in order, saying what each does, while it holds `followers`, the
    /// other profiles whose shared folders follow the profile's clones.
    fn carry_out(
        &self,
        plan: &Plan,
        followers: &crate::work_dir::Followers,
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        let copies = plan.steps.iter().any(|step| {
            matches!(
                step.action,
                Action::CopyFolders { .. } | Action::CopyCaches { .. }
            )
        });
        if copies && !self.machine.pace().lower_priority() {
            out(
                "  note: this OS didn't lower the copy's priority; it still pauses while the \
                 processors are busy"
                    .to_owned(),
            );
        }
        let total = plan.steps.len();
        let mut kept_before = false;
        for (number, step) in plan.steps.iter().enumerate() {
            out(format!("Step {} of {total}: {}", number + 1, step.title));
            match &step.action {
                Action::MakeDrive { batch, record } => self.make_drive(batch, record, out)?,
                Action::CopyFolders { work_dir } => self.copy_folders(work_dir, out)?,
                Action::SwitchFolders { work_dir } => {
                    self.switch_folders(work_dir, followers, out)?;
                }
                Action::CopyCaches { work_dir, caches } => {
                    self.copy_caches(work_dir, caches, out)?;
                }
                Action::SwitchCaches { caches, path } => {
                    self.switch_caches(caches, path.as_ref(), out)?;
                }
                Action::RemoveCaches { caches, leftover } => {
                    self.remove_caches(caches, *leftover, out)?;
                }
                Action::Exclude {
                    folders,
                    markers,
                    commands,
                } => self.exclude(folders, markers, commands, out)?,
            }
            let moved = matches!(
                step.action,
                Action::SwitchFolders { .. } | Action::SwitchCaches { .. }
            );
            if moved && !kept_before {
                kept_before = true;
                self.keep_before(out);
            }
        }
        Ok(())
    }

    /// Keeps the profile's last checks as those before its work folders moved, for its checks
    /// in their new place to measure what the move freed (#2268).
    fn keep_before(&self, out: &mut dyn FnMut(String)) {
        let now = crate::check_history::now_ms();
        match antivirus::record_move(&self.home, &self.profile.name, now) {
            Ok(Some(before)) => out(format!(
                "  kept the profile's last {} checks as those before the move: once {} more \
                 ran in the new place, its boss's capacity check measures what the move freed \
                 of the processors, and suggests a higher machine task budget if that makes \
                 room for more tasks",
                before.checks,
                antivirus::MEASURED_AFTER
            )),
            Ok(None) => {}
            Err(error) => out(format!(
                "  note: couldn't keep the profile's last checks before the move, to measure \
                 what it frees: {error:#}"
            )),
        }
    }

    fn make_drive(
        &self,
        batch: &[Elevated],
        record: &Record,
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        let vhdx = record
            .drive
            .as_ref()
            .map(|drive| drive.vhdx.display().to_string())
            .unwrap_or_default();
        let new = batch
            .iter()
            .any(|step| matches!(step, Elevated::Diskpart { .. }));
        let mut batch = batch.to_vec();
        // Another agent's folders may be on the drive, though it has no file there open now.
        if !new
            && self.why_not(false, true)?.is_some()
            && let Some(Elevated::TryTask { detach, .. }) = batch.last_mut()
        {
            *detach = false;
        }
        let said = match self.machine.run_elevated(&batch) {
            Ok(said) => said,
            Err(error) => {
                let why = match error {
                    ToolError::Missing => "they couldn't start".to_owned(),
                    ToolError::Failed(said) => said,
                };
                let tried = batch.last().map(|step| step.lines().remove(0));
                if tried.is_some_and(|tried| why.contains(&format!("{tried} failed: "))) {
                    // All but the try is done: the next setup makes and tries the task again.
                    let mut record = record.clone();
                    if let Some(drive) = &mut record.drive {
                        drive.task_failed = true;
                    }
                    save_record(&self.home, &record)?;
                    bail!(
                        "the start-up task is made, but it couldn't mount {vhdx} when the setup \
                         tried it: {why}\nOnce that is fixed, run this again."
                    );
                }
                let left = match new {
                    true => format!(
                        "\nIf they made {vhdx} before they stopped, detach it in Disk Management \
                         and delete it before you run this again."
                    ),
                    false => String::new(),
                };
                bail!("the steps that need elevation didn't finish: {why}{left}");
            }
        };
        for line in said.lines().filter(|line| !line.trim().is_empty()) {
            out(format!("  {line}"));
        }
        let mut record = record.clone();
        if let Some(drive) = &mut record.drive {
            // The try has just checked that the letter is a partition of the drive's file.
            let root = self.machine.drive_root(drive.letter);
            let volume = self.machine.facts().volume(&root);
            drive.volume = volume.and_then(|volume| volume.id).or(drive.volume.take());
        }
        save_record(&self.home, &record)
    }

    /// Copies, at a pace, `from` to `to`, then compares the copy with it.
    fn copy(
        &self,
        from: &Path,
        to: &Path,
        follow: bool,
        links: &[(PathBuf, PathBuf)],
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        out(format!("  copying {} to {}", from.display(), to.display()));
        let copied = {
            let mut said = |event: Event| out(paced(event, "the copy"));
            copy::copy_verified(from, to, follow, links, self.machine.pace(), &mut said)?
        };
        out(copied_text(&copied));
        Ok(())
    }

    /// Why `cache`'s original, which an earlier setup left, stays: what of it its copy hasn't
    /// got, which a program that used the old folder may have written since the copy; none
    /// when its copy has all it holds, and it can go.
    fn kept_original(
        &self,
        cache: &CacheMove,
        links: &[(PathBuf, PathBuf)],
        out: &mut dyn FnMut(String),
    ) -> Option<String> {
        let (from, to) = (&cache.from, &cache.to);
        out(format!(
            "  comparing {} with its copy, {}",
            from.display(),
            to.display()
        ));
        let missing = {
            let mut said = |event: Event| out(paced(event, "the comparison"));
            copy::not_in_copy(from, to, links, self.machine.pace(), &mut said)
        };
        let missing = match missing {
            Ok(missing) => missing,
            Err(error) => {
                return Some(format!(
                    "couldn't compare it with its copy, {}: {error:#}",
                    to.display()
                ));
            }
        };
        let [first, rest @ ..] = missing.as_slice() else {
            return None;
        };
        let first = crate::work_dir::rebase(first, to, from).unwrap_or_else(|| first.clone());
        Some(format!(
            "its copy, {}, hasn't got {} as it is there{}, which a program that used the old \
             folder may have written since the copy: keep what you need of it, then remove it",
            to.display(),
            first.display(),
            match rest.len() {
                0 => String::new(),
                n => format!(", nor {n} other things"),
            }
        ))
    }

    /// Makes the work folder `work_dir` (see [`Machine::make_work_folder`]).
    fn make_work_folder(&self, work_dir: &Path) -> Result<()> {
        self.machine.make_work_folder(work_dir).map_err(|why| {
            anyhow!(
                "couldn't make the work folder {}: {why}",
                work_dir.display()
            )
        })
    }

    fn copy_folders(&self, work_dir: &Path, out: &mut dyn FnMut(String)) -> Result<()> {
        self.make_work_folder(work_dir)?;
        crate::work_dir::check(work_dir)?;
        let moves = crate::work_dir::pending(self.profile, work_dir, self.env.as_deref())?;
        if moves.is_empty() {
            out("  nothing to copy: the profile has no worktrees or clones yet".to_owned());
        }
        let links = links_of(
            moves
                .iter()
                .map(|moving| (moving.from.as_path(), moving.to.as_path())),
        );
        for moving in &moves {
            let staged = staging(&moving.to)?;
            if let Some(folder) = staged.parent() {
                fs::create_dir_all(folder)
                    .with_context(|| format!("making {}", folder.display()))?;
            }
            self.copy(&moving.from, &staged, false, &links, out)?;
        }
        Ok(())
    }

    fn switch_folders(
        &self,
        work_dir: &Path,
        followers: &crate::work_dir::Followers,
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        let env = self.env.as_deref();
        let change =
            crate::work_dir::set_held(self.profile, Some(work_dir), env, adopt, followers)?;
        for line in change.lines() {
            out(format!("  {line}"));
        }
        // Copies left beside their places, of what stayed where it was.
        for root in [&change.worktrees, &change.repos] {
            for entry in fs::read_dir(root).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && name.ends_with(STAGED) {
                    let path = entry.path();
                    if let Err(error) = copy::remove_tree(&path) {
                        out(format!(
                            "  note: the copy {} stays: {error}; remove it",
                            path.display()
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Changes the machine's record, made with `work_dir` if there is none.
    fn update_record(
        &self,
        work_dir: Option<&Path>,
        change: impl FnOnce(&mut Record),
    ) -> Result<()> {
        let record = match (load_record(&self.home)?, work_dir) {
            (Some(record), _) => record,
            (None, Some(work_dir)) => Record {
                drive: None,
                work_dir: work_dir.to_path_buf(),
                caches: Vec::new(),
            },
            (None, None) => return Ok(()),
        };
        let mut changed = record.clone();
        change(&mut changed);
        match changed == record {
            true => Ok(()),
            false => save_record(&self.home, &changed),
        }
    }

    fn copy_caches(
        &self,
        work_dir: &Path,
        caches: &[CacheMove],
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        // Recorded first, so a setup that stops knows where they were going.
        self.update_record(Some(work_dir), |record| {
            for cache in caches {
                record
                    .caches
                    .retain(|known| known.variable != cache.variable);
                record.caches.push(cache.clone());
            }
        })?;
        self.make_work_folder(work_dir)?;
        let links = links_of(
            caches
                .iter()
                .map(|cache| (cache.from.as_path(), cache.to.as_path())),
        );
        for cache in caches {
            if let Some(folder) = cache.to.parent() {
                fs::create_dir_all(folder)
                    .with_context(|| format!("making {}", folder.display()))?;
            }
            self.copy(&cache.from, &cache.to, true, &links, out)?;
        }
        Ok(())
    }

    fn run_command(&self, command: &OsCommand, out: &mut dyn FnMut(String)) -> Result<()> {
        for line in command.lines() {
            out(format!("  {line}"));
        }
        self.machine.run(command).map_err(|error| match error {
            ToolError::Missing => anyhow!("{} isn't on this machine", command.program),
            ToolError::Failed(said) => anyhow!("{} failed: {}", command.program, said.trim()),
        })?;
        Ok(())
    }

    fn switch_caches(
        &self,
        caches: &[CacheMove],
        path: Option<&PathMove>,
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        if let Some(moving) = path {
            // Read again: the account's PATH may have changed while the caches were copied.
            let path = path_change(self.machine, moving)?;
            out(format!("  {}", path.line()));
            self.machine
                .set_account_path(&path)
                .map_err(|why| anyhow!("couldn't set your account's PATH: {why}"))?;
        }
        for cache in caches {
            self.run_command(&setx(cache), out)?;
            self.update_record(None, |record| {
                for known in &mut record.caches {
                    if known.variable == cache.variable {
                        known.switched = true;
                    }
                }
            })?;
        }
        Ok(())
    }

    fn remove_caches(
        &self,
        caches: &[CacheMove],
        leftover: bool,
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        let links = links_of(
            caches
                .iter()
                .map(|cache| (cache.from.as_path(), cache.to.as_path())),
        );
        for cache in caches {
            let from = &cache.from;
            // Removing what is its copy, or holds it, would lose the cache.
            if crate::work_dir::within(&cache.to, from) || crate::work_dir::within(from, &cache.to)
            {
                out(format!(
                    "  note: {} stays: it is, holds or is in its copy, {}",
                    from.display(),
                    cache.to.display()
                ));
                continue;
            }
            let is_link =
                fs::symlink_metadata(from).is_ok_and(|meta| meta.file_type().is_symlink());
            let link = is_link.then(|| fs::read_link(from).ok()).flatten();
            // A program that used the old folder may have written in one an earlier setup
            // left, since the copy: it goes only while its copy has all it holds. A link goes
            // as it is, losing nothing.
            if leftover
                && !is_link
                && let Some(why) = self.kept_original(cache, &links, out)
            {
                out(format!("  note: {} stays: {why}", from.display()));
                continue;
            }
            if let Err(error) = copy::remove_tree(from) {
                out(format!(
                    "  note: {} stays: {error}; remove it once nothing has it open",
                    from.display()
                ));
                continue;
            }
            out(format!("  removed {}", from.display()));
            if let Some(target) = link {
                out(format!(
                    "  note: it was a link to {}, which stays as it was: remove it once you \
                     don't need it",
                    target.display()
                ));
            }
            self.update_record(None, |record| {
                record
                    .caches
                    .retain(|known| known.variable != cache.variable);
            })?;
        }
        Ok(())
    }

    fn exclude(
        &self,
        folders: &[PathBuf],
        markers: &[PathBuf],
        commands: &[OsCommand],
        out: &mut dyn FnMut(String),
    ) -> Result<()> {
        for folder in folders {
            fs::create_dir_all(folder).with_context(|| format!("making {}", folder.display()))?;
        }
        for folder in markers {
            let file = folder.join(NEVER_INDEX);
            fs::write(&file, b"").with_context(|| format!("writing {}", file.display()))?;
            out(format!("  wrote {}", file.display()));
        }
        for command in commands {
            self.run_command(command, out)?;
        }
        Ok(())
    }
}

/// The step that makes the task of `drive`, `record`'s, again, for its `problems`.
fn repair_step(record: &Record, drive: &Drive, problems: &[String]) -> Result<Step> {
    let drive = Drive {
        task_version: MOUNT_VERSION,
        task_failed: false,
        ..drive.clone()
    };
    let batch = task_batch(&drive, true)?;
    Ok(Step {
        what: format!(
            "Repair the scheduled task {}, which mounts {} as {}:, and try it: {}. It needs \
             elevation: Windows asks once.",
            drive.task,
            drive.vhdx.display(),
            drive.letter,
            problems.join("; ")
        ),
        title: "repair the start-up task and try it, which takes up to 10 minutes when it fails \
                (Windows asks for elevation)"
            .to_owned(),
        commands: batch.iter().flat_map(Elevated::lines).collect(),
        action: Action::MakeDrive {
            batch,
            record: Record {
                drive: Some(drive),
                ..record.clone()
            },
        },
    })
}

/// The step that removes `caches`' originals: with `leftover`, those an earlier setup moved,
/// each once its copy is found to hold all it does.
fn remove_step(caches: Vec<CacheMove>, leftover: bool) -> Step {
    let named: Vec<String> = caches
        .iter()
        .map(|cache| format!("{} ({})", cache.what, cache.from.display()))
        .collect();
    let which = match leftover {
        true => {
            "which an earlier setup moved, each once it is compared with its copy again and \
             found to hold nothing its copy hasn't got (a program that used the old folder may \
             have written in it since)"
        }
        false => "following no link",
    };
    Step {
        what: format!(
            "Remove the originals of {}, {which}: a link goes, never what it leads to.",
            listed(&named)
        ),
        title: "remove the caches' originals".to_owned(),
        commands: Vec::new(),
        action: Action::RemoveCaches { caches, leftover },
    }
}

/// What a copy, or a comparison, `what`, says as it pauses or goes on.
fn paced(event: Event, what: &str) -> String {
    match event {
        Event::Paused(load) => format!(
            "  paused: the processors are {load}% busy; {what} goes on once they are under \
             {BUSY_PERCENT}%"
        ),
        Event::Resumed => "  going on".to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::copy::tests::FakePace;
    use super::*;
    use crate::work_folders::fake::Fake;

    /// The answers a test's owner gives, in turn, and the questions it was asked.
    #[derive(Default)]
    struct Answers {
        answers: RefCell<VecDeque<String>>,
        asked: RefCell<Vec<String>>,
    }

    impl Answers {
        fn new(answers: &[&str]) -> Self {
            Self {
                answers: RefCell::new(answers.iter().map(|a| (*a).to_owned()).collect()),
                ..Self::default()
            }
        }
    }

    impl Owner for Answers {
        fn ask(&self, question: &str, default: &str) -> Result<String> {
            self.asked.borrow_mut().push(question.to_owned());
            let answer = self.answers.borrow_mut().pop_front().unwrap_or_default();
            Ok(match answer.is_empty() {
                true => default.to_owned(),
                false => answer,
            })
        }

        fn agrees(&self, question: &str) -> Result<bool> {
            self.asked.borrow_mut().push(question.to_owned());
            let answer = self.answers.borrow_mut().pop_front();
            Ok(matches!(answer.as_deref(), Some("y" | "yes")))
        }
    }

    /// A machine whose facts are a fake OS's: it records the commands it is asked to run,
    /// elevated or not, and runs none.
    struct FakeMachine {
        facts: Fake,
        pace: FakePace,
        ran: RefCell<Vec<OsCommand>>,
        elevated: RefCell<Vec<Vec<Elevated>>>,
        /// The commands that fail, by how they start.
        failing: Vec<String>,
        /// The elevated batches fail at their last step, for this reason.
        try_fails: Option<String>,
        letters: Vec<char>,
        /// Drive roots by letter, which the elevated steps make as mounting the drive would;
        /// other drives' are `L:\`.
        roots: Vec<(char, PathBuf)>,
        /// The account's PATH as its registry keeps it, or why it can't be read; and each
        /// PATH written to it, in order.
        path: RefCell<Result<Option<AccountPath>, String>>,
        paths_written: RefCell<Vec<AccountPath>>,
        /// The work folders it was asked to make, in order.
        work_folders: RefCell<Vec<PathBuf>>,
    }

    /// The account's PATH a test machine's registry keeps, with its variables unexpanded.
    fn account_path(value: &str) -> Result<Option<AccountPath>, String> {
        Ok(Some(AccountPath {
            expand: true,
            value: value.to_owned(),
        }))
    }

    impl FakeMachine {
        fn new(facts: Fake) -> Self {
            Self {
                facts,
                pace: FakePace::default(),
                ran: RefCell::default(),
                elevated: RefCell::default(),
                failing: Vec::new(),
                try_fails: None,
                letters: vec!['E', 'W'],
                roots: Vec::new(),
                path: RefCell::new(account_path(
                    r"C:\Users\me\.cargo\bin;%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;",
                )),
                paths_written: RefCell::default(),
                work_folders: RefCell::default(),
            }
        }

        /// Every command it was asked to run, elevated or not, as the owner reads them.
        fn commands(&self) -> Vec<String> {
            let elevated = self.elevated.borrow();
            let batches = elevated.iter().flatten().filter_map(Elevated::command);
            batches
                .chain(self.ran.borrow().iter().cloned())
                .map(|command| command.lines().join("\n"))
                .collect()
        }
    }

    impl Machine for FakeMachine {
        fn facts(&self) -> &dyn OsFacts {
            &self.facts
        }

        fn run(&self, command: &OsCommand) -> Result<String, ToolError> {
            self.ran.borrow_mut().push(command.clone());
            let text = command.lines().join("\n");
            match self.failing.iter().any(|start| text.starts_with(start)) {
                true => Err(ToolError::Failed("refused".to_owned())),
                false => Ok(String::new()),
            }
        }

        fn run_elevated(&self, batch: &[Elevated]) -> Result<String, ToolError> {
            self.elevated.borrow_mut().push(batch.to_vec());
            for (_, root) in &self.roots {
                fs::create_dir_all(root).unwrap();
            }
            match &self.try_fails {
                Some(why) => Err(ToolError::Failed(format!(
                    "{} failed: {why}",
                    batch.last().unwrap().lines()[0]
                ))),
                None => Ok("done".to_owned()),
            }
        }

        fn free_letters(&self) -> Vec<char> {
            self.letters.clone()
        }

        fn drive_root(&self, letter: char) -> PathBuf {
            self.roots
                .iter()
                .find(|(known, _)| *known == letter)
                .map_or_else(
                    || PathBuf::from(format!("{letter}:\\")),
                    |(_, root)| root.clone(),
                )
        }

        fn free_space(&self, _path: &Path) -> Option<u64> {
            Some(1 << 40)
        }

        fn account_path(&self) -> Result<Option<AccountPath>, String> {
            self.path.borrow().clone()
        }

        fn set_account_path(&self, path: &AccountPath) -> Result<(), String> {
            self.paths_written.borrow_mut().push(path.clone());
            *self.path.borrow_mut() = Ok(Some(path.clone()));
            Ok(())
        }

        fn make_work_folder(&self, folder: &Path) -> Result<(), String> {
            self.work_folders.borrow_mut().push(folder.to_path_buf());
            fs::create_dir_all(folder).map_err(|error| error.to_string())
        }

        fn pace(&self) -> &dyn Pace {
            &self.pace
        }
    }

    /// The Dev Drive of file `vhdx`, W:, as this release's setup records it.
    pub(crate) fn made_drive(vhdx: &Path) -> Drive {
        Drive {
            vhdx: vhdx.to_path_buf(),
            size_gb: 100,
            letter: 'W',
            task: MOUNT_TASK.to_owned(),
            task_version: MOUNT_VERSION,
            task_failed: false,
            volume: None,
        }
    }

    /// The setup's record of `drive`, with the work folder `work_dir` there.
    pub(in crate::work_drive) fn recorded(drive: &Drive, work_dir: &Path) -> Record {
        Record {
            drive: Some(drive.clone()),
            work_dir: work_dir.to_path_buf(),
            caches: Vec::new(),
        }
    }

    /// Windows refusing an account that isn't an administrator's.
    fn denied() -> Result<&'static str, ToolError> {
        Err(ToolError::Failed("Access is denied.".to_owned()))
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// Profile `p` in the Proofkin home `home`.
    fn profile_in(home: &Path) -> Profile {
        let profile = Profile::open_in(&home.join("profiles"), "p").unwrap();
        profile.save().unwrap();
        profile
    }

    /// Runs the setup: what it came to, and what it said.
    fn run_setup(
        profile: &Profile,
        options: &Options,
        machine: &FakeMachine,
        owner: &Answers,
    ) -> (Result<Outcome>, String) {
        let mut lines = Vec::new();
        let outcome = setup(profile, options, machine, owner, &mut |line| {
            lines.push(line)
        });
        (outcome, lines.join("\n"))
    }

    fn dry_run() -> Options {
        Options {
            dry_run: true,
            ..Options::default()
        }
    }

    const ALLOWED: &str = "Developer volumes are enabled.\n";
    const NOT_DEV_DRIVE: &str = "This is not a developer volume.\n";
    const TRUSTED: &str = "This is a trusted developer volume.\n";

    /// A Windows machine whose Proofkin home `home` is on C:, which isn't a Dev Drive, with the
    /// account's CARGO_HOME, RUSTUP_HOME and pnpm store there.
    fn windows(home: &Path) -> Fake {
        Fake::new(Os::Windows)
            .var("USERPROFILE", r"C:\Users\me")
            .var("LOCALAPPDATA", r"C:\Users\me\AppData\Local")
            .var("ProgramData", r"C:\ProgramData")
            .var("SystemRoot", r"C:\Windows")
            .exists(&[
                text(home).as_str(),
                r"C:\Users\me\.cargo",
                r"C:\Users\me\.rustup",
                r"C:\Users\me\AppData\Local\pnpm\store",
            ])
            .volume(r"C:\", r"C:\", "NTFS")
            .volume(&text(home), r"C:\", "NTFS")
            .answer("fsutil devdrv query", Ok(ALLOWED))
            .answer("fsutil devdrv query C:", Ok(NOT_DEV_DRIVE))
    }

    /// WSL whose Proofkin home `home` is on Windows' file system, under /mnt/, as is the
    /// account's CARGO_HOME; its home folder is its own.
    fn wsl(home: &Path) -> Fake {
        let on_windows = "/mnt/c/Users/me/proofkin";
        Fake::new(Os::Wsl)
            .var("HOME", "/home/me")
            .var("CARGO_HOME", "/mnt/c/Users/me/.cargo")
            .link(&text(home), on_windows)
            .exists(&[on_windows, "/home/me", "/mnt/c/Users/me/.cargo"])
    }

    /// macOS with Spotlight indexing its data volume and Time Machine backing it up, with the
    /// Proofkin home `home` and the account's CARGO_HOME on it.
    fn macos(home: &Path) -> Fake {
        let data = "/System/Volumes/Data";
        Fake::new(Os::MacOs)
            .var("HOME", "/Users/me")
            .exists(&[text(home).as_str(), "/Users/me/.cargo"])
            .volume("/Users", data, "apfs")
            .volume(&text(home), data, "apfs")
            .answer(
                &format!("mdutil -s {data}"),
                Ok("/System/Volumes/Data:\n\tIndexing enabled. \n"),
            )
            .answer(
                "tmutil destinationinfo",
                Ok("====\nName          : Backup\nKind          : Local\nID            : 1\n"),
            )
            .answer_prefix("tmutil isexcluded ", Ok("[Included]    /Users/me\n"))
    }

    fn assert_says(said: &str, wants: &[&str]) {
        for want in wants {
            assert!(said.contains(want), "{want:?} in\n{said}");
        }
    }

    /// #2268: on Windows, a dry run shows each step: a Dev Drive (a dynamic VHDX formatted as
    /// one, trusted) and a scheduled task that does nothing but mount it at start-up, in one
    /// elevated batch; the worktrees and clones copied gently, compared, and moved by the
    /// profile's work folder; the toolchain caches copied, their variables and PATH pointed at
    /// the copies for the account, and their originals removed. It says what stays and that
    /// antivirus exclusions are each organization's decision, asks nothing and changes nothing.
    #[test]
    fn windows_dry_run_shows_the_dev_drive_the_moves_and_the_variables_and_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(windows(home.path()));
        let owner = Answers::default();
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &owner);
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        assert_says(
            &said,
            &[
                "Work drive of profile p on Windows:",
                concat!(
                    r"1. Make a Dev Drive: C:\ProgramData\Proofkin\work-drive.vhdx, a VHDX that ",
                    "grows as it fills, to at most 100 GB, formatted as a Dev Drive (ReFS) that ",
                    r"Windows trusts, as W:; and a scheduled task, Proofkin\Mount work drive, ",
                    "that does nothing but mount it when Windows starts and when someone signs ",
                    "in, tried once with the drive detached. Both need elevation: Windows asks ",
                    "once.",
                ),
                r"make the folder C:\ProgramData\Proofkin, which only SYSTEM and administrators may use",
                r"diskpart /s, with a script it writes in C:\ProgramData\Proofkin, reading:",
                concat!(
                    r#"create vdisk file="C:\ProgramData\Proofkin\work-drive.vhdx" "#,
                    "maximum=102400 type=expandable",
                ),
                "assign letter=W",
                "format W: /DevDrv /Q /V:Proofkin, reading:",
                "fsutil devdrv trust W:",
                r"make the scheduled task Proofkin\Mount work drive, which SYSTEM runs",
                r"$image = 'C:\ProgramData\Proofkin\work-drive.vhdx';",
                "Mount-DiskImage -ImagePath $image -StorageType VHDX",
                concat!(
                    r"run the task Proofkin\Mount work drive once as SYSTEM, with the drive ",
                    "detached first unless something uses it",
                ),
                concat!(
                    r"beside their new places in W:\proofkin, gently: one thread at low ",
                    "priority, pausing while the processors are 80% busy or more; then compare ",
                    "each copy with its original, byte by byte.",
                ),
                r"3. Point profile p's work folder at W:\proofkin",
                concat!(
                    r"its worktrees go to W:\proofkin\worktrees\p and its clones to ",
                    r"W:\proofkin\repos\p",
                ),
                concat!(
                    r"4. Copy CARGO_HOME (C:\Users\me\.cargo) to W:\proofkin\caches\cargo and ",
                    r"RUSTUP_HOME (C:\Users\me\.rustup) to W:\proofkin\caches\rustup gently",
                ),
                concat!(
                    "5. Point CARGO_HOME and RUSTUP_HOME at the copies for your account, and ",
                    r"PATH at W:\proofkin\caches\cargo\bin in place of C:\Users\me\.cargo\bin, ",
                    "through the registry, keeping every other entry as it is:",
                ),
                concat!(
                    r"set PATH in HKCU\Environment (REG_EXPAND_SZ) to: ",
                    r"W:\proofkin\caches\cargo\bin;%USERPROFILE%\AppData\Local\Microsoft\",
                    "WindowsApps;",
                ),
                r"setx CARGO_HOME W:\proofkin\caches\cargo",
                r"setx RUSTUP_HOME W:\proofkin\caches\rustup",
                concat!(
                    r"6. Remove the originals of CARGO_HOME (C:\Users\me\.cargo) and ",
                    r"RUSTUP_HOME (C:\Users\me\.rustup), following no link",
                ),
                r"the pnpm store (C:\Users\me\AppData\Local\pnpm\store) stays where it is",
                ANTIVIRUS,
                "Nothing changed: --dry-run only shows the steps.",
            ],
        );
        assert!(machine.commands().is_empty(), "{:?}", machine.commands());
        assert!(machine.paths_written.borrow().is_empty());
        assert!(owner.asked.borrow().is_empty(), "a dry run asks nothing");
        assert!(!home.path().join(RECORD).exists());
        assert_eq!(profile.reload().unwrap().config.work_dir, None);
    }

    /// #2268: on Windows, `--to` moves the work folders to a Dev Drive the machine has, making
    /// none, and refuses a folder that isn't on a Dev Drive Windows trusts; and one on a volume
    /// fsutil can't open unelevated, as on most machines, saying it couldn't tell and how to.
    #[test]
    fn windows_uses_a_dev_drive_the_machine_has_and_refuses_one_it_doesnt_trust() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let facts = windows(home.path())
            .exists(&[r"D:\", r"E:\", r"F:\"])
            .volume(r"D:\", r"D:\", "NTFS")
            .volume(r"E:\", r"E:\", "ReFS")
            .volume(r"F:\", r"F:\", "ReFS")
            .answer("fsutil devdrv query D:", Ok(NOT_DEV_DRIVE))
            .answer("fsutil devdrv query E:", Ok(TRUSTED))
            .answer(
                "fsutil devdrv query F:",
                Err(ToolError::Failed(
                    "Failed to open the volume.\nError 5: Access is denied.\n".into(),
                )),
            );
        let machine = FakeMachine::new(facts);
        let to = |folder: &str| Options {
            to: Some(PathBuf::from(folder)),
            ..dry_run()
        };
        let (outcome, said) =
            run_setup(&profile, &to(r"E:\proofkin"), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        assert_says(
            &said,
            &[
                r"2. Point profile p's work folder at E:\proofkin",
                r"CARGO_HOME (C:\Users\me\.cargo) to E:\proofkin\caches\cargo",
            ],
        );
        assert!(!said.contains("Make a Dev Drive"), "{said}");

        let (outcome, said) =
            run_setup(&profile, &to(r"D:\proofkin"), &machine, &Answers::default());
        let error = format!("{:#}", outcome.unwrap_err());
        assert!(
            error.contains(r"D:\proofkin isn't on a Dev Drive Windows trusts"),
            "{error}\n{said}"
        );

        let (outcome, said) =
            run_setup(&profile, &to(r"F:\proofkin"), &machine, &Answers::default());
        let error = format!("{:#}", outcome.unwrap_err());
        assert_says(
            &error,
            &[
                "couldn't tell whether F:\\proofkin is on a Dev Drive Windows trusts (fsutil \
                 devdrv query F: said ",
                "run this setup from an elevated prompt to use it",
            ],
        );
        assert!(!said.contains("Steps:"), "{said}");
        assert!(machine.commands().is_empty());
    }

    /// #2268: in WSL, a dry run shows the worktrees and clones under /mnt/ copied gently onto
    /// the distribution's own file system and the profile's work folder pointed there, says
    /// which caches under /mnt/ stay and how to move them, and changes nothing.
    #[test]
    fn wsl_dry_run_moves_the_folders_off_mnt_and_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(wsl(home.path()));
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        assert_says(
            &said,
            &[
                "Work drive of profile p on WSL:",
                "beside their new places in /home/me/proofkin-work, gently",
                "2. Point profile p's work folder at /home/me/proofkin-work",
                "its worktrees go to /home/me/proofkin-work/worktrees/p and its clones to \
                 /home/me/proofkin-work/repos/p",
                "CARGO_HOME (/mnt/c/Users/me/.cargo) is under /mnt/ too, and stays: set \
                 CARGO_HOME to a folder on the distribution's own file system",
                ANTIVIRUS,
                "Nothing changed: --dry-run only shows the steps.",
            ],
        );
        assert!(!said.contains("Dev Drive"), "{said}");
        assert!(machine.commands().is_empty());
        assert_eq!(profile.reload().unwrap().config.work_dir, None);
    }

    /// #2268: on macOS, a dry run shows Spotlight and Time Machine exclusions for each work
    /// folder they index or back up (a .metadata_never_index file each, and one tmutil
    /// addexclusion), and changes nothing.
    #[test]
    fn macos_dry_run_adds_spotlight_and_time_machine_exclusions_and_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(macos(home.path()));
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        let worktrees = text(&profile.worktrees_dir());
        assert_says(
            &said,
            &[
                "Work drive of profile p on macOS:",
                &format!("1. Keep Spotlight out of the worktrees ({worktrees}),"),
                "and CARGO_HOME (/Users/me/.cargo): a .metadata_never_index file in each",
                "write /Users/me/.cargo/.metadata_never_index",
                &format!("2. Keep Time Machine out of the worktrees ({worktrees}),"),
                &format!("tmutil addexclusion {worktrees} "),
                " /Users/me/.cargo",
                ANTIVIRUS,
                "Nothing changed: --dry-run only shows the steps.",
            ],
        );
        assert!(machine.commands().is_empty());
        assert!(!profile.worktrees_dir().exists());
    }

    /// #2268: on Linux the setup changes nothing, dry run or not, and says why.
    #[test]
    fn linux_changes_nothing_and_says_why() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(Fake::new(Os::Linux));
        for options in [dry_run(), Options::default()] {
            let owner = Answers::default();
            let (outcome, said) = run_setup(&profile, &options, &machine, &owner);
            assert_eq!(outcome.unwrap(), Outcome::Nothing, "{said}");
            assert_says(
                &said,
                &[
                    "On Linux, Proofkin changes nothing: what this setup fixes elsewhere \
                     doesn't slow builds here",
                    "proofkin doctor --profile p shows its share of the processors",
                    ANTIVIRUS,
                    "Nothing changed.",
                ],
            );
            assert!(owner.asked.borrow().is_empty());
        }
        assert!(machine.commands().is_empty());
    }

    /// #2268: the setup asks where the Dev Drive's file goes and how large it may grow, with
    /// defaults, shows the steps, and acts only once the owner agrees: an owner who says no
    /// changes nothing.
    #[test]
    fn the_setup_changes_nothing_when_the_owner_says_no() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let worktree = profile.worktrees_dir().join("app");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("readme.txt"), "work").unwrap();
        let mut machine = FakeMachine::new(windows(&home));
        machine.roots = vec![('W', root.path().join("W"))];
        let owner = Answers::new(&["", "", "n"]);
        let (outcome, said) = run_setup(&profile, &Options::default(), &machine, &owner);
        assert_eq!(outcome.unwrap(), Outcome::Declined, "{said}");
        assert_eq!(
            *owner.asked.borrow(),
            [
                "Where should the Dev Drive's file go? It is a VHDX that grows as it fills.",
                "How large may it grow, in GB (at least 50)?",
                "Go ahead with these steps?",
            ]
        );
        assert_says(
            &said,
            &[r"1. Make a Dev Drive: C:\ProgramData\Proofkin\work-drive.vhdx"],
        );
        assert!(said.ends_with("Nothing changed."), "{said}");
        assert!(machine.commands().is_empty(), "{:?}", machine.commands());
        assert!(!root.path().join("W").exists());
        assert!(!home.join(RECORD).exists());
        assert_eq!(profile.reload().unwrap().config.work_dir, None);
        assert_eq!(
            fs::read_to_string(worktree.join("readme.txt")).unwrap(),
            "work"
        );
    }

    /// #2268: the setup refuses, asking and changing nothing, while the profile's agent runs or
    /// a task or check works in one of its worktrees; and, as it moves the toolchain caches
    /// every agent on the machine uses, while another profile's agent runs. A dry run still
    /// shows the steps, and says why the setup can't run now.
    #[test]
    fn the_setup_refuses_while_the_agent_a_task_or_another_agent_runs() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let mut machine = FakeMachine::new(windows(&home));
        machine.roots = vec![('W', root.path().join("W"))];
        let refused = || {
            let owner = Answers::new(&["", "", "y"]);
            let (outcome, _) = run_setup(&profile, &Options::default(), &machine, &owner);
            let error = format!("{:#}", outcome.unwrap_err());
            assert!(owner.asked.borrow().is_empty(), "{error}");
            error
        };

        let agent = profile.lock_instance().unwrap();
        let said = refused();
        assert!(said.contains("profile 'p''s agent is running"), "{said}");
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown);
        assert_says(&said, &["Not now: profile 'p''s agent is running"]);
        drop(agent);

        // A task holds worktree app/boss/1.
        let cache = profile.worktrees_dir().join("app/boss/.cache");
        fs::create_dir_all(&cache).unwrap();
        let task = fs::File::create(cache.join("1.lock")).unwrap();
        task.try_lock().unwrap();
        let said = refused();
        assert!(
            said.contains("a task or check works in profile 'p''s worktree app/boss/1"),
            "{said}"
        );
        drop(task);

        let other = Profile::open_in(&home.join("profiles"), "q").unwrap();
        other.save().unwrap();
        let agent = other.lock_instance().unwrap();
        let said = refused();
        assert!(
            said.contains(
                "profile 'q''s agent runs on this machine, and its checks use the toolchain \
                 caches this setup moves"
            ),
            "{said}"
        );
        drop(agent);

        assert!(machine.commands().is_empty(), "{:?}", machine.commands());
        assert_eq!(profile.reload().unwrap().config.work_dir, None);
    }

    /// #2268: run for real on Windows (faked), the setup makes the Dev Drive and its start-up
    /// task in one elevated batch, copies the worktrees and clones beside their new places,
    /// points the profile's work folder there (its shared folder follows) and removes the
    /// originals; copies CARGO_HOME and RUSTUP_HOME, points their variables and PATH at the
    /// copies, and removes their originals. One that stops midway (here at a variable the
    /// account refuses) loses nothing: run again, it asks for no second elevation, keeps what
    /// it copied, and finishes.
    #[test]
    fn the_setup_moves_everything_once_and_goes_on_after_a_stop() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let worktree = profile.worktrees_dir().join("notes");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("todo.txt"), "work").unwrap();
        let clone = profile.repos_dir().join("app");
        fs::create_dir_all(&clone).unwrap();
        fs::write(clone.join("a.txt"), "app").unwrap();
        // The profile's last 2 checks, which the move keeps as those before it.
        for at_ms in [1, 2] {
            let window = antivirus::Window {
                at_ms,
                millis: 60_000,
                processors: 16,
                antivirus: std::collections::BTreeMap::from([("MsMpEng".to_owned(), 60_000)]),
                check_cpu_ms: None,
                checks: None,
            };
            antivirus::keep(&home, &worktree, window).unwrap();
        }
        profile
            .update_shares(|shares| {
                shares.add("app", &clone, crate::Access::Full)?;
                Ok(())
            })
            .unwrap();
        let (cargo, rustup) = (root.path().join("cargo"), root.path().join("rustup"));
        fs::create_dir_all(cargo.join("bin")).unwrap();
        fs::write(cargo.join("bin").join("cargo.exe"), "cargo").unwrap();
        fs::create_dir_all(&rustup).unwrap();
        fs::write(rustup.join("settings.toml"), "toolchain").unwrap();
        let drive = root.path().join("W");
        // The account's PATH, with an entry that isn't ASCII, as its registry keeps it.
        let old_bin = format!("{}\\bin", text(&cargo));
        let code = r"C:\Users\José\AppData\Local\Programs\Microsoft VS Code\bin";
        let facts = Fake::new(Os::Windows)
            .var("CARGO_HOME", &text(&cargo))
            .var("RUSTUP_HOME", &text(&rustup))
            .var("SystemRoot", r"C:\Windows")
            .exists(&[
                text(root.path()).as_str(),
                text(&cargo).as_str(),
                text(&rustup).as_str(),
                text(&drive).as_str(),
            ])
            .volume(&text(root.path()), r"C:\", "NTFS")
            .volume(&text(&drive), r"W:\", "ReFS")
            .volume_id(r"\\?\Volume{1}\")
            .answer("fsutil devdrv query", Ok(ALLOWED))
            .answer("fsutil devdrv query C:", Ok(NOT_DEV_DRIVE))
            .answer("fsutil devdrv query W:", Ok(TRUSTED))
            .answer_prefix("schtasks /Query", denied());
        let mut machine = FakeMachine::new(facts);
        machine.letters = vec!['W'];
        machine.roots = vec![('W', drive.clone())];
        machine.failing = vec!["setx RUSTUP_HOME".to_owned()];
        machine.path = RefCell::new(account_path(&format!(r"{old_bin};{code};C:\tools")));

        let owner = Answers::new(&["", "", "y"]);
        let (outcome, said) = run_setup(&profile, &Options::default(), &machine, &owner);
        let error = format!("{:#}", outcome.unwrap_err());
        assert!(error.contains("setx failed: refused"), "{error}\n{said}");
        assert_says(
            &said,
            &["kept the profile's last 2 checks as those before the move"],
        );
        assert_eq!(machine.elevated.borrow().len(), 1);
        assert!(
            *machine.pace.lowered.borrow(),
            "the copies ran at low priority"
        );
        let work = drive.join("proofkin");
        let profile = profile.reload().unwrap();
        assert_eq!(profile.config.work_dir.as_deref(), Some(work.as_path()));
        let notes = work.join("worktrees").join("p").join("notes");
        assert_eq!(fs::read_to_string(notes.join("todo.txt")).unwrap(), "work");
        let moved = work.join("repos").join("p").join("app");
        assert_eq!(fs::read_to_string(moved.join("a.txt")).unwrap(), "app");
        assert!(!worktree.exists() && !clone.exists(), "{said}");
        let shared = profile.shares().unwrap().get("app").unwrap().path.clone();
        assert_eq!(
            fs::canonicalize(shared).unwrap(),
            fs::canonicalize(&moved).unwrap()
        );
        let caches = work.join("caches");
        assert_eq!(
            fs::read_to_string(caches.join("cargo").join("bin").join("cargo.exe")).unwrap(),
            "cargo"
        );
        assert!(
            cargo.exists() && rustup.exists(),
            "the originals stay until the end"
        );
        let record = load_record(&home).unwrap().unwrap();
        let switched: Vec<(&str, bool)> = record
            .caches
            .iter()
            .map(|cache| (cache.variable.as_str(), cache.switched))
            .collect();
        assert_eq!(switched, [("CARGO_HOME", true), ("RUSTUP_HOME", false)]);

        machine.failing.clear();
        let owner = Answers::new(&["y"]);
        let (outcome, said) = run_setup(&profile, &Options::default(), &machine, &owner);
        assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
        assert_eq!(*owner.asked.borrow(), ["Go ahead with these steps?"]);
        assert_eq!(machine.elevated.borrow().len(), 1, "no second elevation");
        assert_says(
            &said,
            &[
                "1 file was there already, from a setup that stopped",
                "which an earlier setup moved",
                "Check the work folders with: proofkin doctor --profile p",
            ],
        );
        assert!(!cargo.exists() && !rustup.exists(), "{said}");
        assert_eq!(
            fs::read_to_string(caches.join("rustup").join("settings.toml")).unwrap(),
            "toolchain"
        );
        assert!(load_record(&home).unwrap().unwrap().caches.is_empty());

        let ran = machine.ran.borrow();
        let args = |program: &str, first: &str| -> Vec<Vec<String>> {
            ran.iter()
                .filter(|command| command.program == program && command.args[0] == first)
                .map(|command| command.args.clone())
                .collect()
        };
        let new_bin = text(&caches.join("cargo").join("bin"));
        assert_eq!(
            *machine.paths_written.borrow(),
            [AccountPath {
                expand: true,
                value: format!(r"{new_bin};{code};C:\tools"),
            }],
            "every other entry as it was, its own text unchanged"
        );
        assert!(args("reg", "add").is_empty() && args("reg", "query").is_empty());
        let cargo_home = text(&caches.join("cargo"));
        assert_eq!(
            args("setx", "CARGO_HOME"),
            [["CARGO_HOME", cargo_home.as_str()]]
        );
        let rustup_home = text(&caches.join("rustup"));
        let set = ["RUSTUP_HOME", rustup_home.as_str()];
        assert_eq!(
            args("setx", "RUSTUP_HOME"),
            [set, set],
            "refused once, then set"
        );
    }

    /// #2268: no step on any OS touches antivirus exclusions: the commands each OS's steps run
    /// are only the Dev Drive's, the variables' and Time Machine's, the elevated process runs
    /// no other program, and each OS's steps say that antivirus exclusions are each
    /// organization's security decision.
    #[test]
    fn no_step_touches_antivirus_exclusions() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let antivirus = [
            "mppreference",
            "exclusionpath",
            "exclusionprocess",
            "exclusionextension",
            "mpcmdrun",
            "defender",
            "mdatp",
            "wdavdaemon",
        ];
        let programs = [
            "diskpart",
            "powershell",
            "format",
            "fsutil",
            "schtasks",
            "setx",
            "tmutil",
        ];
        let options = dry_run();
        let owner = Answers::default();
        for facts in [windows(home.path()), wsl(home.path()), macos(home.path())] {
            let os = facts.os();
            let machine = FakeMachine::new(facts);
            let setup = Setup {
                profile: &profile,
                env: None,
                home: home.path().to_path_buf(),
                machine: &machine,
                owner: &owner,
                options: &options,
            };
            let plan = match os {
                Os::Windows => setup.windows().unwrap(),
                Os::Wsl => setup.wsl().unwrap(),
                _ => setup.macos(),
            };
            assert!(!plan.steps.is_empty(), "{os:?}");
            assert!(
                plan.notes.iter().any(|note| note.contains(ANTIVIRUS)),
                "{os:?}: {:?}",
                plan.notes
            );
            for step in &plan.steps {
                if let Action::MakeDrive { batch, .. } = &step.action {
                    check_batch(batch).unwrap();
                }
                for command in step.action.os_commands() {
                    let said = command.lines().join("\n").to_lowercase();
                    assert!(
                        programs.contains(&command.program.as_str()),
                        "{os:?}: {said}"
                    );
                    for word in antivirus {
                        assert!(!said.contains(word), "{os:?}: {said}");
                    }
                }
            }
        }

        // The elevated process runs only the Dev Drive's own steps: anything else is refused
        // before it runs a thing.
        let report = home.path().join("report.json");
        let made = home.path().join("made");
        let batch = [
            Elevated::MakeFolder(made.clone()),
            Elevated::Run(OsCommand::new(
                "powershell",
                &["-Command", "Add-MpPreference", "-ExclusionPath", r"W:\"],
            )),
        ];
        let mut ran = Vec::new();
        let error = run_batch(&batch, &report, &mut |item| {
            ran.push(item.clone());
            Ok(String::new())
        })
        .unwrap_err();
        assert!(
            error.to_string().contains(
                "the elevated process runs only the steps that make the setup's Dev Drive and \
                 its start-up task"
            ),
            "{error}"
        );
        assert!(run_elevated_batch(&encode_batch(&batch).unwrap(), &report).is_err());
        assert!(ran.is_empty() && !made.exists() && !report.exists());
    }

    /// The command of the elevated step at `at`.
    fn step_command(batch: &mut [Elevated], at: usize) -> &mut OsCommand {
        match &mut batch[at] {
            Elevated::Run(command) => command,
            _ => panic!("step {at} runs no command of its own"),
        }
    }

    /// #2268: the elevated process runs a batch only when it is exactly the steps the setup
    /// builds for a Dev Drive, or for its start-up task alone (#5056): a task of another name or
    /// for another drive, a format of another volume, a check of another drive before the format
    /// or none, an fsutil step more (one that changes which filters, such as Defender's, attach
    /// to Dev Drives) or a diskpart script with commands more (smuggled in by a file name with a
    /// line break) is refused before it runs a thing, and never overwrites a report that is
    /// there. The setup refuses such a file name itself, and keeps a quote in one inside the
    /// task's PowerShell string. What it runs, it runs in order until a step fails, and
    /// reports: no format runs once the check of its drive failed.
    #[test]
    fn the_elevated_process_runs_only_the_setups_own_dev_drive_steps() {
        let dir = tempfile::tempdir().unwrap();
        let drive = |vhdx: &str| made_drive(Path::new(vhdx));
        let ours = drive(r"C:\ProgramData\Proofkin\work-drive.vhdx");
        let genuine = drive_batch(&ours).unwrap();
        let mut other_drives = genuine.clone();
        other_drives[5] = Elevated::MakeTask(drive(r"C:\Users\me\other.vhdx"));
        let other_name = task_batch(
            &Drive {
                task: r"Microsoft\Windows\Defrag\ScheduledDefrag".to_owned(),
                ..ours.clone()
            },
            true,
        )
        .unwrap();
        let mut other_volume = genuine.clone();
        step_command(&mut other_volume, 3).args[0] = "C:".to_owned();
        let mut other_check = genuine.clone();
        other_check[2] = Elevated::CheckDrive {
            vhdx: PathBuf::from(r"C:\ProgramData\Proofkin\work-drive.vhdx"),
            letter: 'C',
        };
        let mut no_check = genuine.clone();
        no_check.remove(2);
        let mut one_more = genuine.clone();
        one_more.push(Elevated::Run(OsCommand::new(
            "fsutil",
            &["devdrv", "setfiltersallowed", "PrjFlt"],
        )));
        let smuggled = drive_batch(&drive(
            "C:\\work.vhdx\" maximum=102400 type=expandable\r\nselect disk 0\r\nclean\r\n\
                 create vdisk file=\"C:\\other.vhdx",
        ))
        .unwrap();
        let report = dir.path().join("report.json");
        for (batch, what) in [
            (&other_drives, "a task for another drive"),
            (&other_name, "a task of another name"),
            (&other_volume, "a format of C:"),
            (&other_check, "a check of C: before the format"),
            (&no_check, "a format with no check of its drive before it"),
            (&one_more, "an fsutil step more"),
            (&smuggled, "diskpart commands smuggled in by a line break"),
        ] {
            let mut ran = 0;
            let error = run_batch(batch, &report, &mut |_| {
                ran += 1;
                Ok(String::new())
            })
            .unwrap_err();
            assert!(
                error.to_string().starts_with(
                    "the elevated process runs only the steps that make the setup's Dev Drive"
                ),
                "{what}: {error}"
            );
            assert_eq!(ran, 0, "{what}");
            assert!(!report.exists(), "{what}");
        }

        // A quote ends a PowerShell string: the task's string keeps it, doubled.
        let quoted = drive_batch(&drive("C:\\Dev Drives\\it\u{2019}s.vhdx")).unwrap();
        let script = quoted[5].lines();
        let image = "  $image = 'C:\\Dev Drives\\it\u{2019}\u{2019}s.vhdx';".to_owned();
        assert!(script.contains(&image), "{script:?}");
        check_batch(&quoted).unwrap();
        // The task alone, with the drive detached or left, in a command line Windows takes.
        for detach in [true, false] {
            check_batch(&task_batch(&ours, detach).unwrap()).unwrap();
        }
        // With room for the report's path, as ShellExecuteEx takes about 2,000 characters.
        let encoded = encode_batch(&genuine).unwrap();
        assert!(encoded.len() < 1800, "{}", encoded.len());

        // The setup's own steps run in order until one fails, and the report says what each
        // said; a report that is there already is never written over.
        let mut ran = Vec::new();
        let all = run_batch(&genuine, &report, &mut |item| {
            ran.push(item.clone());
            match ran.len() {
                3 => Err("W: is not a partition of the disk image diskpart attached".to_owned()),
                _ => Ok(String::new()),
            }
        })
        .unwrap();
        assert!(!all);
        assert_eq!(
            ran,
            genuine[..3],
            "no format once the check of its drive failed"
        );
        assert_eq!(
            read_report(&report).unwrap(),
            "make the folder C:\\ProgramData\\Proofkin, which only SYSTEM and administrators may \
             use: done\ndiskpart /s, with a script it writes in C:\\ProgramData\\Proofkin: \
             done\ncheck that W: is the partition diskpart made of \
             C:\\ProgramData\\Proofkin\\work-drive.vhdx, with no file system yet failed: W: is \
             not a partition of the disk image diskpart attached"
        );
        let mut again = 0;
        assert!(
            run_batch(&genuine, &report, &mut |_| {
                again += 1;
                Ok(String::new())
            })
            .is_err()
        );
        assert_eq!(again, 0, "nothing runs without a new report to write");

        // The setup refuses such a file name before it asks or runs anything.
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(windows(home.path()));
        for (vhdx, why) in [
            ("C:\\work.vhdx\r\nclean\r\nrem .vhdx", "a control character"),
            ("C:\\100%.vhdx", "'%'"),
        ] {
            let options = Options {
                vhdx: Some(PathBuf::from(vhdx)),
                ..dry_run()
            };
            let owner = Answers::default();
            let (outcome, said) = run_setup(&profile, &options, &machine, &owner);
            let error = format!("{:#}", outcome.unwrap_err());
            assert!(
                error.contains(&format!("the Dev Drive's file can't have {why}")),
                "{error}\n{said}"
            );
            assert!(owner.asked.borrow().is_empty());
        }
        assert!(machine.commands().is_empty());
    }

    /// #2268: once a setup moved the toolchain caches to its Dev Drive, a later one (here
    /// another profile's) leaves them where they are though fsutil can't open that drive
    /// unelevated, as on most machines, and so can't tell it is a Dev Drive: it moves the
    /// profile's folders there, and never copies a cache onto itself nor removes it.
    #[test]
    fn a_later_setup_leaves_the_caches_on_the_work_drive_where_they_are() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let worktree = profile.worktrees_dir().join("notes");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("todo.txt"), "work").unwrap();
        let drive = root.path().join("W");
        let work = drive.join("proofkin");
        let cargo = work.join("caches").join("cargo");
        fs::create_dir_all(cargo.join("bin")).unwrap();
        fs::write(cargo.join("bin").join("cargo.exe"), "cargo").unwrap();
        let id = r"\\?\Volume{1}\";
        let mut made = made_drive(Path::new(r"C:\ProgramData\Proofkin\work-drive.vhdx"));
        made.volume = Some(id.to_owned());
        save_record(&home, &recorded(&made, &work)).unwrap();
        let facts = Fake::new(Os::Windows)
            .var("CARGO_HOME", &text(&cargo))
            .var("SystemRoot", r"C:\Windows")
            .exists(&[text(root.path()).as_str(), text(&cargo).as_str()])
            .volume(&text(root.path()), r"C:\", "NTFS")
            .volume(&text(&drive), r"W:\", "ReFS")
            .volume_id(id)
            .answer("fsutil devdrv query", Ok(ALLOWED))
            .answer("fsutil devdrv query C:", denied())
            .answer("fsutil devdrv query W:", denied())
            .answer_prefix("schtasks /Query", denied());
        let mut machine = FakeMachine::new(facts);
        machine.roots = vec![('W', drive.clone())];

        let owner = Answers::new(&["y"]);
        let (outcome, said) = run_setup(&profile, &Options::default(), &machine, &owner);
        assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
        assert!(!said.contains("CARGO_HOME ("), "{said}");
        assert_eq!(
            fs::read_to_string(cargo.join("bin").join("cargo.exe")).unwrap(),
            "cargo"
        );
        assert!(machine.commands().is_empty(), "{:?}", machine.commands());
        let profile = profile.reload().unwrap();
        assert_eq!(profile.config.work_dir.as_deref(), Some(work.as_path()));
        let moved = work.join("worktrees").join("p").join("notes");
        assert_eq!(fs::read_to_string(moved.join("todo.txt")).unwrap(), "work");
    }

    /// #5056: the setup repairs the start-up task an earlier release made, though the drive is
    /// mounted and the folders are on it, with one elevation for the task and its try, and then
    /// finds nothing to do; it repairs it for a drive that isn't mounted too, moving nothing,
    /// unless `--to` names another drive, which it then looks at as before. It
    /// leaves the drive attached while another profile's agent runs. When SYSTEM couldn't mount
    /// it, it says why, never that the drive's file is to be deleted, and the next one tries
    /// again.
    #[test]
    fn the_setup_repairs_an_earlier_releases_start_up_task_once() {
        for there in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            let mut profile = profile_in(&home);
            let drive = root.path().join("W");
            let work = drive.join("proofkin");
            profile.config.work_dir = Some(work.clone());
            profile.save().unwrap();
            let mut old = made_drive(Path::new(r"C:\ProgramData\Proofkin\work-drive.vhdx"));
            old.task_version = 0;
            save_record(&home, &recorded(&old, &work)).unwrap();
            let id = r"\\?\Volume{1}\";
            let facts = Fake::new(Os::Windows)
                .exists(&[text(root.path()).as_str()])
                .volume(&text(root.path()), r"C:\", "NTFS")
                .volume(&text(&drive), r"W:\", "ReFS")
                .volume_id(id)
                .answer("fsutil devdrv query", Ok(ALLOWED))
                .answer_prefix("fsutil devdrv query ", denied())
                .answer_prefix("schtasks /Query", denied());
            let mut machine = FakeMachine::new(facts);
            machine.roots = vec![('W', drive.clone())];
            if there {
                fs::create_dir_all(&work).unwrap();
            }
            let repair = |machine: &FakeMachine| {
                run_setup(
                    &profile,
                    &Options::default(),
                    machine,
                    &Answers::new(&["y"]),
                )
            };

            if !there {
                let options = Options {
                    to: Some(PathBuf::from(r"E:\proofkin")),
                    dry_run: true,
                    ..Options::default()
                };
                // No volume at W:, and no answer about the task: it isn't asked for.
                let facts = Fake::new(Os::Windows)
                    .exists(&[text(root.path()).as_str()])
                    .answer("fsutil devdrv query", Ok(ALLOWED))
                    .answer_prefix("fsutil devdrv query ", denied());
                let mut gone = FakeMachine::new(facts);
                gone.roots = vec![('W', drive.clone())];
                let (outcome, said) = run_setup(&profile, &options, &gone, &Answers::new(&[]));
                let error = format!("{:#}", outcome.expect_err(&said));
                assert!(error.contains(r"whether E:\proofkin is on"), "{error}");
            }

            machine.try_fails = Some("try 20 of 20: The file is locked.".to_owned());
            let error = format!("{:#}", repair(&machine).0.unwrap_err());
            assert!(error.contains("20 of 20: The file is locked."), "{error}");
            assert!(!error.contains("delete"), "{error}");
            let failed = load_record(&home).unwrap().unwrap().drive.unwrap();
            assert!(failed.task_failed && failed.task_version == MOUNT_VERSION);

            machine.try_fails = None;
            let other = Profile::open_in(&home.join("profiles"), "other").unwrap();
            other.save().unwrap();
            let running = other.hold_instance().unwrap().unwrap();
            let (outcome, said) = repair(&machine);
            assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
            drop(running);
            let mut made = made_drive(&old.vhdx);
            assert_eq!(
                *machine.elevated.borrow(),
                [true, false].map(|detach| task_batch(&made, detach).unwrap()),
                "one elevation each, and the drive stays attached while another agent runs"
            );
            made.volume = Some(id.to_owned());
            assert_eq!(load_record(&home).unwrap().unwrap().drive, Some(made));

            let (outcome, said) = repair(&machine);
            assert_eq!(outcome.unwrap(), Outcome::Nothing, "{said}");
            assert_eq!(machine.elevated.borrow().len(), 2);
        }
    }

    /// #5056: the setup records which volume its drive is, so another Dev Drive that got the
    /// letter isn't taken for it: the setup then moves nothing there, and mounts its own again.
    #[test]
    fn the_setup_moves_nothing_to_another_dev_drive_on_its_drives_letter() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        fs::create_dir_all(profile.worktrees_dir().join("notes")).unwrap();
        let drive = root.path().join("W");
        let work = drive.join("proofkin");
        fs::create_dir_all(&work).unwrap();
        let mut old = made_drive(Path::new(r"C:\ProgramData\Proofkin\work-drive.vhdx"));
        old.task_version = 0;
        save_record(&home, &recorded(&old, &work)).unwrap();
        let machine = |id: &str| {
            let facts = Fake::new(Os::Windows)
                .exists(&[text(root.path()).as_str(), text(&work).as_str()])
                .volume(&text(root.path()), r"C:\", "NTFS")
                .volume(&text(&drive), r"W:\", "ReFS")
                .volume_id(id)
                .answer("fsutil devdrv query", Ok(ALLOWED))
                .answer_prefix("fsutil devdrv query ", denied())
                .answer_prefix("schtasks /Query", denied());
            let mut machine = FakeMachine::new(facts);
            machine.roots = vec![('W', drive.clone())];
            machine
        };
        let (ours, other) = (r"\\?\Volume{1}\", r"\\?\Volume{2}\");
        let (outcome, said) = run_setup(
            &profile,
            &Options::default(),
            &machine(ours),
            &Answers::new(&["y"]),
        );
        assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
        let made = load_record(&home).unwrap().unwrap().drive.unwrap();
        assert_eq!(made.volume.as_deref(), Some(ours));

        let other_profile = Profile::open_in(&home.join("profiles"), "other").unwrap();
        other_profile.save().unwrap();
        fs::create_dir_all(other_profile.worktrees_dir().join("notes")).unwrap();
        for (id, mounted) in [(ours, true), (other, false)] {
            let none = Answers::default();
            let (outcome, said) = run_setup(&other_profile, &dry_run(), &machine(id), &none);
            assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
            let missing = said.contains("the drive isn't mounted as W:");
            assert_eq!(missing, !mounted, "{said}");
            assert_eq!(said.contains("Copy "), mounted, "{said}");
        }
    }

    /// #5056: while the record doesn't say which volume the drive is, as when Windows didn't
    /// tell, the setup doesn't trust a Dev Drive on its letter: it has the elevated try check
    /// the letter against the drive's file first, and moves nothing when that fails.
    #[test]
    fn the_setup_verifies_a_drive_whose_volume_isnt_recorded_before_it_moves_anything() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let notes = profile.worktrees_dir().join("notes");
        fs::create_dir_all(&notes).unwrap();
        let drive = root.path().join("W");
        let work = drive.join("proofkin");
        fs::create_dir_all(&work).unwrap();
        let made = made_drive(Path::new(r"C:\ProgramData\Proofkin\work-drive.vhdx"));
        save_record(&home, &recorded(&made, &work)).unwrap();
        // Windows tells the volume's file system, never its name.
        let facts = Fake::new(Os::Windows)
            .exists(&[text(root.path()).as_str(), text(&work).as_str()])
            .volume(&text(root.path()), r"C:\", "NTFS")
            .volume(&text(&drive), r"W:\", "ReFS")
            .answer("fsutil devdrv query", Ok(ALLOWED))
            .answer_prefix("fsutil devdrv query ", denied())
            .answer_prefix("schtasks /Query", denied());
        let mut machine = FakeMachine::new(facts);
        machine.roots = vec![('W', drive)];
        let unverified = "couldn't verify that W: is the setup's drive";
        let run = |machine: &FakeMachine| {
            let yes = Answers::new(&["y"]);
            run_setup(&profile, &Options::default(), machine, &yes)
        };

        machine.try_fails = Some("W: is not a partition of the disk image".to_owned());
        let (outcome, said) = run(&machine);
        let error = format!("{:#}", outcome.unwrap_err());
        assert!(
            error.contains("not a partition of the disk image"),
            "{error}"
        );
        assert_says(&said, &[unverified]);
        assert!(notes.is_dir(), "moved to an unverified drive: {said}");

        machine.try_fails = None;
        let (outcome, said) = run(&machine);
        assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
        assert!(!notes.exists(), "{said}");
        let kept = load_record(&home).unwrap().unwrap().drive.unwrap();
        assert_eq!(kept.volume, None);
        let (_, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_says(&said, &[unverified]);
    }

    /// #2268: when two of the profile's places hold a folder of one name (its own work folder's
    /// worktrees, and those a stopped agent left next to the profiles folder before it had one),
    /// the setup copies and moves the first, as `proofkin profile set work-dir` moves them, and
    /// the other stays where it is: neither's files are lost.
    #[test]
    fn the_setup_moves_the_first_of_two_folders_bound_for_one_place_and_loses_neither() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        profile
            .save_work_dir(Some(&root.path().join("own")))
            .unwrap();
        let profile = profile.reload().unwrap();
        let first = profile.worktrees_dir().join("app");
        fs::create_dir_all(&first).unwrap();
        fs::write(first.join("work.txt"), "in its work folder").unwrap();
        let left = profile.default_work_folder(WORKTREES).join("app");
        fs::create_dir_all(&left).unwrap();
        fs::write(left.join("work.txt"), "left next to the profiles").unwrap();
        let drive = root.path().join("E");
        let facts = Fake::new(Os::Windows)
            .exists(&[text(root.path()).as_str(), text(&drive).as_str()])
            .volume(&text(root.path()), r"C:\", "NTFS")
            .volume(&text(&drive), r"E:\", "ReFS")
            .answer("fsutil devdrv query", Ok(ALLOWED))
            .answer("fsutil devdrv query C:", Ok(NOT_DEV_DRIVE))
            .answer("fsutil devdrv query E:", Ok(TRUSTED));
        let machine = FakeMachine::new(facts);
        let work = drive.join("proofkin");
        let options = Options {
            to: Some(work.clone()),
            ..Options::default()
        };
        let (outcome, said) = run_setup(&profile, &options, &machine, &Answers::new(&["y"]));
        assert_eq!(outcome.unwrap(), Outcome::Done, "{said}");
        let moved = work.join("worktrees").join("p").join("app");
        assert_eq!(
            fs::read_to_string(moved.join("work.txt")).unwrap(),
            "in its work folder"
        );
        assert!(!first.exists(), "{said}");
        assert_eq!(
            fs::read_to_string(left.join("work.txt")).unwrap(),
            "left next to the profiles"
        );
        assert_says(&said, &[&format!("{} stays where it is", left.display())]);
    }

    /// #2268: the setup puts the new CARGO_HOME\bin on the account's PATH from the account's
    /// own PATH as its registry keeps it, read and written as Unicode through the registry,
    /// never as a tool prints it, so every other entry keeps its text, one that isn't ASCII
    /// too. It refuses, before it shows its steps, when it can't read it as text: the PATH it
    /// wrote would lose every entry of the one there. An account with no PATH of its own gets
    /// one with only the new folder.
    #[test]
    fn the_setup_never_writes_a_path_it_couldnt_read() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path());
        let machine = FakeMachine::new(windows(home.path()));
        for why in [
            "Access is denied. (os error 5)",
            "it is a REG_BINARY, not text",
        ] {
            *machine.path.borrow_mut() = Err(why.to_owned());
            let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
            let error = format!("{:#}", outcome.unwrap_err());
            assert_says(
                &error,
                &[
                    &format!("couldn't read your account's PATH as text ({why})"),
                    ": nothing changed",
                ],
            );
            assert!(!said.contains("Steps:"), "{said}");
        }

        *machine.path.borrow_mut() = Ok(None);
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        assert_says(
            &said,
            &[r"set PATH in HKCU\Environment (REG_EXPAND_SZ) to: W:\proofkin\caches\cargo\bin"],
        );

        *machine.path.borrow_mut() = Ok(Some(AccountPath {
            expand: false,
            value: r"C:\Users\me\.cargo\bin;C:\Programme\Größe\bin;D:\工具".to_owned(),
        }));
        let (outcome, said) = run_setup(&profile, &dry_run(), &machine, &Answers::default());
        assert_eq!(outcome.unwrap(), Outcome::Shown, "{said}");
        assert_says(
            &said,
            &[concat!(
                r"set PATH in HKCU\Environment (REG_SZ) to: W:\proofkin\caches\cargo\bin;",
                r"C:\Programme\Größe\bin;D:\工具"
            )],
        );
        assert!(machine.paths_written.borrow().is_empty());
    }

    /// #2268: an original a setup left behind (a file in it was open as it removed it) goes,
    /// in a later setup, only while its copy has all it holds: what a program that used the old
    /// folder wrote in it since the copy keeps it there, and the setup says so; what the copy
    /// holds more, written since with the new variables, is no reason to keep it, and stays.
    #[test]
    fn a_leftover_original_goes_only_while_its_copy_has_all_it_holds() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = profile_in(&home);
        let (from, to) = (root.path().join("old"), root.path().join("new"));
        for dir in [&from, &to] {
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::write(dir.join("config.toml"), "kept").unwrap();
        }
        fs::write(to.join("bin").join("new.exe"), "installed since").unwrap();
        fs::write(from.join("credentials.toml"), "written since").unwrap();
        let cache = CacheMove {
            what: "CARGO_HOME".to_owned(),
            variable: "CARGO_HOME".to_owned(),
            from: from.clone(),
            to: to.clone(),
            switched: true,
        };
        let record = Record {
            drive: None,
            work_dir: root.path().join("work"),
            caches: vec![cache.clone()],
        };
        save_record(&home, &record).unwrap();
        let machine = FakeMachine::new(Fake::new(Os::Windows));
        let (options, owner) = (Options::default(), Answers::default());
        let setup = Setup {
            profile: &profile,
            env: None,
            home: home.clone(),
            machine: &machine,
            owner: &owner,
            options: &options,
        };
        let remove = || {
            let mut said = Vec::new();
            let caches = [cache.clone()];
            setup
                .remove_caches(&caches, true, &mut |line| said.push(line))
                .unwrap();
            said.join("\n")
        };

        let said = remove();
        assert_says(
            &said,
            &[&format!(
                "note: {} stays: its copy, {}, hasn't got {} as it is there",
                from.display(),
                to.display(),
                from.join("credentials.toml").display()
            )],
        );
        assert!(from.join("credentials.toml").is_file());
        assert_eq!(load_record(&home).unwrap(), Some(record));

        fs::remove_file(from.join("credentials.toml")).unwrap();
        let said = remove();
        assert_says(&said, &[&format!("removed {}", from.display())]);
        assert!(!from.exists());
        assert_eq!(
            fs::read_to_string(to.join("bin").join("new.exe")).unwrap(),
            "installed since"
        );
        assert!(load_record(&home).unwrap().unwrap().caches.is_empty());
    }
}
