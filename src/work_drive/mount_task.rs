//! The scheduled task that mounts the setup's Dev Drive (#5056): what it runs and when, whether
//! the one a machine has is this release's, the setup's try of it as SYSTEM, and doctor's line.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::time::Duration;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::system::powershell_path;
use super::{Drive, MOUNT_TASK, OsCommand, check_drive_script, load_record, powershell};
use super::{single_quoted, under};
use crate::setup::ToolError;
use crate::work_folders::{Finding, Os, OsFacts, Status};

/// The task's version, in its definition and in the setup's record: a change to what it runs
/// or when raises it, so the setup repairs the tasks made before. Earlier releases' have none.
pub(super) const MOUNT_VERSION: u32 = 1;
/// How often the task tries to mount the drive, and the seconds between two tries.
const TRIES: u32 = 20;
const PAUSE_SECONDS: u32 = 15;
/// How long the task may run: its tries' pauses take 5 minutes of it.
const TIME_LIMIT: &str = "PT10M";
/// The log of the tries that failed, beside the drive's file.
const LOG: &str = "mount.log";
/// What a data partition is, as GPT names it: not the reserved one Windows adds.
const DATA_PARTITION: &str = "{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}";
const EARLIER: &str = "the start-up task is an earlier release's: it tries once, only when \
    Windows starts, never on battery, and logs nothing";
/// How often the setup looks at the task it tries, and how many times: 10 minutes, as long as
/// the task may run.
const POLL: Duration = Duration::from_secs(5);
const POLLS: u32 = 120;

/// The log beside `drive`'s file.
fn log_path(drive: &Drive) -> PathBuf {
    let vhdx = drive.vhdx.to_string_lossy();
    let folder = vhdx.rfind(['\\', '/']).map_or("", |at| &vhdx[..=at]);
    PathBuf::from(format!("{folder}{LOG}"))
}

/// The PowerShell the task runs, a statement or block's part a line. It has no double quote, as
/// it is one argument in them, and no `%` or `$(`, which Task Scheduler would expand.
pub(super) fn script_lines(drive: &Drive) -> Vec<String> {
    let letter = drive.letter;
    [
        "$ErrorActionPreference = 'Stop';".to_owned(),
        format!("$image = {};", single_quoted(&drive.vhdx.to_string_lossy())),
        format!(
            "$log = {};",
            single_quoted(&log_path(drive).to_string_lossy())
        ),
        // The folder is the administrators': doctor, unelevated, reads the log all the same.
        "function Note($try, $why) { try {".to_owned(),
        "  if (-not (Test-Path -LiteralPath $log)) { [IO.File]::WriteAllText($log, ''); \
         $null = icacls $log /grant '*S-1-5-32-545:R' };"
            .to_owned(),
        "  if ((Get-Item -LiteralPath $log).Length -gt 1MB) { [IO.File]::WriteAllText($log, '') };"
            .to_owned(),
        format!(
            "  $line = [DateTime]::UtcNow.ToString('s') + 'Z try ' + $try + ' of {TRIES}: ' + \
             ($why -replace '\\s+', ' ').Trim();"
        ),
        "  [IO.File]::AppendAllText($log, $line + [char]10) } catch { } };".to_owned(),
        format!("for ($try = 1; $try -le {TRIES}; $try++) {{ try {{"),
        "  $disk = Get-DiskImage -ImagePath $image;".to_owned(),
        "  if (-not $disk.Attached) { \
         $null = Mount-DiskImage -ImagePath $image -StorageType VHDX; \
         $disk = Get-DiskImage -ImagePath $image };"
            .to_owned(),
        "  if (-not $disk.Attached) { throw 'Windows did not attach the disk image' };".to_owned(),
        format!(
            "  $parts = @(Get-Partition -DiskNumber $disk.Number | \
             Where-Object {{ $_.GptType -eq '{DATA_PARTITION}' }});"
        ),
        "  if ($parts.Count -eq 0) { throw 'the disk image has no data partition' };".to_owned(),
        format!(
            "  if (@($parts | Where-Object {{ $_.DriveLetter -eq '{letter}' }}).Count -eq 0) {{"
        ),
        format!(
            "    $at = @{{ DiskNumber = $disk.Number; \
             PartitionNumber = $parts[0].PartitionNumber }}; \
             Set-Partition @at -NewDriveLetter '{letter}';"
        ),
        format!(
            "    if ((Get-Partition @at).DriveLetter -ne '{letter}') \
             {{ throw 'the partition did not get the letter {letter}:' }} }};"
        ),
        "  exit 0 } catch { Note $try $_.Exception.Message };".to_owned(),
        format!("  if ($try -lt {TRIES}) {{ Start-Sleep -Seconds {PAUSE_SECONDS} }} }};"),
        "exit 1".to_owned(),
    ]
    .into()
}

/// The task's definition for `drive`, as Task Scheduler's XML, with Windows' own PowerShell at
/// `powershell`: SYSTEM runs it half a minute after Windows starts and when anyone signs in,
/// also on battery. Each account may read it, so that doctor, unelevated, can tell it is this
/// release's.
pub(super) fn definition(drive: &Drive, powershell: &Path) -> String {
    let script: Vec<String> = script_lines(drive)
        .iter()
        .map(|line| line.trim().to_owned())
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Version>{MOUNT_VERSION}</Version>
    <Description>Mounts Proofkin's work drive.</Description>
    <SecurityDescriptor>D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FR;;;BU)</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
      <Delay>PT30S</Delay>
    </BootTrigger>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>{TIME_LIMIT}</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>-NoProfile -NonInteractive -Command "{}"</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        escaped(&powershell.to_string_lossy()),
        escaped(&script.join(" ")),
    )
}

/// `text` as XML holds it.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The elements of `xml`, a task's definition as Windows gave it, each by its path, such as
/// `Task/Actions/Exec`, with its own text: those before the first part that isn't XML.
fn elements(xml: &str) -> Vec<(String, String)> {
    // Without the zero bytes UTF-16 has, should schtasks print that, nor what marks it.
    let xml = xml.replace('\0', "");
    let mut reader = Reader::from_str(xml.trim_start_matches(|c| c != '<'));
    let mut found: Vec<(String, String)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    while let Ok(event) = reader.read_event() {
        let text = match &event {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name();
                let name: &str = name.as_ref();
                let path = match open.last() {
                    Some(&parent) => format!("{}/{name}", found[parent].0),
                    None => name.to_owned(),
                };
                if matches!(event, Event::Start(_)) {
                    open.push(found.len());
                }
                found.push((path, String::new()));
                continue;
            }
            Event::End(_) => {
                open.pop();
                continue;
            }
            Event::Text(text) => text.to_string(),
            Event::GeneralRef(name) => format!("&{};", &**name),
            Event::Eof => break,
            _ => continue,
        };
        if let Some(&element) = open.last() {
            found[element].1.push_str(&text);
        }
    }
    for (_, text) in &mut found {
        if let Ok(plain) = quick_xml::escape::unescape(text) {
            *text = plain.trim().to_owned();
        }
    }
    found
}

/// Whether `said` is `ours` as schtasks prints it: in the console's code page, which may not
/// have a path's letters, so each one outside ASCII may read as one to four others.
fn reads_as(said: &str, ours: &str) -> bool {
    let Some(other) = ours.find(|c: char| !c.is_ascii()) else {
        return said == ours;
    };
    let (start, rest) = ours.split_at(other);
    let Some(said) = said.strip_prefix(start) else {
        return false;
    };
    let others = rest.find(|c: char| c.is_ascii()).unwrap_or(rest.len());
    let most = 4 * rest[..others].chars().count();
    let mut ends = said.char_indices().map(|(at, c)| at + c.len_utf8());
    ends.by_ref()
        .take(most)
        .any(|end| reads_as(&said[end..], &rest[others..]))
}

/// What is wrong with the task whose definition Windows gave as `xml`, if anything: it must
/// start when this release's does, as SYSTEM, and run its script for `drive` and nothing else,
/// with Windows' own PowerShell at `powershell`.
fn outdated(drive: &Drive, powershell: &Path, xml: &str) -> Option<&'static str> {
    let said = elements(xml);
    let ours = elements(&definition(drive, powershell));
    let is = |path: &str, want: &str| {
        let mut texts = said.iter().filter(|(at, _)| at == path);
        texts.next().is_some_and(|(_, text)| text == want) && texts.next().is_none()
    };
    if !is("Task/RegistrationInfo/Version", &MOUNT_VERSION.to_string()) {
        return Some(EARLIER);
    }
    let settings = [
        ("Task/Principals/Principal/UserId", "S-1-5-18"),
        ("Task/Settings/DisallowStartIfOnBatteries", "false"),
        ("Task/Settings/StopIfGoingOnBatteries", "false"),
        ("Task/Settings/StartWhenAvailable", "true"),
        ("Task/Settings/ExecutionTimeLimit", TIME_LIMIT),
    ];
    // All that is in `part`, but that it is enabled: Windows may leave that out.
    let within = |all: &[(String, String)], part: &str| {
        let kept = |(path, text): &&(String, String)| {
            path.starts_with(part) && !(path.ends_with("/Enabled") && text == "true")
        };
        let mut kept: Vec<_> = all.iter().filter(kept).cloned().collect();
        kept.sort();
        kept
    };
    let same = |part: &str| {
        let (said, ours) = (within(&said, part), within(&ours, part));
        said.len() == ours.len()
            && said.iter().zip(&ours).all(|((at, text), (path, want))| {
                let program = path.ends_with("/Command") && text.eq_ignore_ascii_case(want);
                at == path && (program || reads_as(text, want))
            })
    };
    let unchanged = settings.iter().all(|(path, want)| is(path, want))
        && !is("Task/Settings/Enabled", "false")
        && same("Task/Triggers/")
        && same("Task/Actions/");
    (!unchanged).then_some("the start-up task was changed since the setup made it")
}

/// Whether Windows has a drive at `root`: some drivers' volumes have no canonical path.
pub(super) fn there(facts: &dyn OsFacts, root: &Path) -> bool {
    let volume = || facts.volume(root).and_then(|volume| volume.file_system);
    facts.real_path(root).is_some() || volume().is_some()
}

/// Whether `drive` is mounted at `root`, which is `there`, as far as an unelevated process can
/// tell: not when the volume there isn't the one the setup recorded, or isn't ReFS, as a Dev
/// Drive is. Without a recorded volume, a ReFS one may still be another: [`problems`] says so.
pub(super) fn mounted(facts: &dyn OsFacts, drive: &Drive, root: &Path, there: bool) -> bool {
    let (system, id) = facts
        .volume(root)
        .map_or((None, None), |volume| (volume.file_system, volume.id));
    let same = |ours: &String| id.is_some_and(|id| id.eq_ignore_ascii_case(ours));
    there
        && system.is_none_or(|system| system.eq_ignore_ascii_case("ReFS"))
        && drive.volume.as_ref().is_none_or(same)
}

/// What the setup repairs of `drive`, which is `mounted` or not, and its task: nothing when the
/// drive is mounted, its volume is recorded and its task is this release's, as its definition
/// says or, when this account can't read it, the setup's record. The repair's try checks that
/// the letter is a partition of the drive's file, before the setup moves anything there.
pub(super) fn problems(facts: &dyn OsFacts, drive: &Drive, mounted: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if !mounted {
        problems.push(format!(
            "the drive isn't mounted as {}: (its file is {})",
            drive.letter,
            drive.vhdx.display()
        ));
    } else if drive.volume.is_none() {
        problems.push(format!(
            "couldn't verify that {}: is the setup's drive: its record doesn't say which volume \
             that is",
            drive.letter
        ));
    }
    let asked = facts.run("schtasks", &["/Query", "/TN", &drive.task, "/XML"]);
    let wrong = match asked {
        Ok(xml) => {
            let windows = facts.windows_folder().unwrap_or_default();
            outdated(drive, &powershell_path(&windows), &xml)
        }
        Err(_) if drive.task_version < MOUNT_VERSION => Some(EARLIER),
        // Any account may read this release's task, so Windows means it. In another language
        // than English, the setup's record stands.
        Err(ToolError::Failed(said)) if said.contains("cannot find the file") => {
            Some("the start-up task isn't there")
        }
        Err(_) => None,
    };
    if let Some(wrong) = wrong {
        problems.push(wrong.to_owned());
    } else if drive.task_failed {
        problems.push("the start-up task couldn't mount the drive when the setup tried it".into());
    }
    problems
}

/// The last failure in the log `bytes`: when, which try and why.
fn last_failure(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty());
    last.map(str::to_owned)
}

/// Doctor's line on the work drive the setup made, if it made one, by its record in the
/// Proofkin home `home`: whether it is mounted, whether its task is this release's, and the last
/// failure in its log, which `read` reads.
pub(crate) fn finding(
    home: &Path,
    profile: &str,
    facts: &dyn OsFacts,
    read: &dyn Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> Option<Finding> {
    let found = |status, detail| {
        Some(Finding {
            status,
            what: "work drive",
            detail,
        })
    };
    let drive = match load_record(home) {
        Ok(record) => record?.drive?,
        Err(error) => return found(Status::Miss, format!("{error:#}")),
    };
    let root = under(Os::Windows, Path::new(&format!("{}:\\", drive.letter)), &[]);
    let mounted = mounted(facts, &drive, &root, there(facts, &root));
    let problems = problems(facts, &drive, mounted);
    let log = log_path(&drive);
    let last = match read(&log) {
        Ok(bytes) => last_failure(&bytes)
            .map(|last| format!(". The last failure in {}: {last}", log.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(". Couldn't read {}: {error}", log.display())),
    }
    .unwrap_or_default();
    match problems.is_empty() {
        true => found(
            Status::Ok,
            format!(
                "{}: is mounted, and the task {MOUNT_TASK} mounts it at start-up and sign-in{last}",
                drive.letter
            ),
        ),
        false => found(
            Status::Miss,
            format!(
                "{}{last}. Fix: proofkin setup work-drive --profile {profile}",
                problems.join("; ")
            ),
        ),
    }
}

/// What the setup's try of the task needs of the machine, elevated.
pub(crate) trait Trial {
    /// Runs `command`: what it printed, or why it failed.
    fn run(&self, command: &OsCommand) -> Result<String, String>;
    /// The volume `letter`, held for this process alone until dropped: none while anything has
    /// a file or folder on it open.
    fn hold(&self, letter: char) -> Option<Box<dyn Any>>;
    /// What the log at `path` holds: nothing when there is none.
    fn log(&self, path: &Path) -> Vec<u8>;
    fn wait(&self, duration: Duration);
}

/// The PowerShell that prints the state of `task`, when it last ran and its exit status, as
/// numbers: what schtasks prints is in the machine's language.
fn state_script(task: &str) -> String {
    let (folder, name) = task.rsplit_once('\\').unwrap_or(("", task));
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $task = Get-ScheduledTask -TaskPath {} -TaskName {}; \
         $info = $task | Get-ScheduledTaskInfo; $at = 0; \
         if ($info.LastRunTime) {{ $at = $info.LastRunTime.Ticks }}; \
         '' + [int]$task.State + ' ' + $at + ' ' + $info.LastTaskResult",
        single_quoted(&format!("\\{folder}\\")),
        single_quoted(name)
    )
}

/// [`state_script`]'s numbers in `said`.
fn state(said: &str) -> Option<(u32, i64, i64)> {
    let mut words = said.split_whitespace();
    let state = words.next()?.parse().ok()?;
    Some((
        state,
        words.next()?.parse().ok()?,
        words.next()?.parse().ok()?,
    ))
}

/// What a drive's disk image is, by any letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Image {
    Detached,
    /// With its data partition's letter, when it has just one such partition, with a letter.
    Attached(Option<char>),
}

/// The PowerShell that prints whether the disk image `vhdx` is attached, with the code of each
/// data partition's letter: 0 for one without.
fn image_script(vhdx: &Path) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; $image = Get-DiskImage -ImagePath {}; \
         if (-not $image.Attached) {{ 'detached' }} else {{ 'attached'; \
         Get-Partition -DiskNumber $image.Number | \
         Where-Object {{ $_.GptType -eq '{DATA_PARTITION}' }} | \
         ForEach-Object {{ [int]$_.DriveLetter }} }}",
        single_quoted(&vhdx.to_string_lossy())
    )
}

/// What [`image_script`] `said`.
fn image(said: &str) -> Option<Image> {
    let mut words = said.split_whitespace();
    match words.next()? {
        "detached" => Some(Image::Detached),
        "attached" => {
            let codes: Vec<u8> = words.map(str::parse).collect::<Result<_, _>>().ok()?;
            Some(Image::Attached(match codes[..] {
                [code] if code.is_ascii_alphabetic() => Some(code.into()),
                _ => None,
            }))
        }
        _ => None,
    }
}

/// Runs `drive`'s task once, as Windows does, and waits for what it came to: done only when the
/// task said so and `drive`'s letter is a partition of its own file. With `detach`, the drive is
/// detached first, whatever letter it has, for SYSTEM to mount it, but never while anything uses
/// it: one that stayed attached, or may have, is said to be untried. Why it failed is what this
/// run logged, never an earlier one.
pub(super) fn try_task(machine: &dyn Trial, drive: &Drive, detach: bool) -> Result<String, String> {
    let (letter, task) = (drive.letter, drive.task.as_str());
    let file = single_quoted(&drive.vhdx.to_string_lossy());
    let schtasks = |does: &str| machine.run(&OsCommand::new("schtasks", &[does, "/TN", task]));
    let ours = || machine.run(&powershell(&check_drive_script(&drive.vhdx, letter)));
    let on_image = |does: &str| {
        machine.run(&powershell(&format!(
            "$ErrorActionPreference = 'Stop'; $null = {does} -ImagePath {file}"
        )))
    };
    let image_now = || {
        let said = machine.run(&powershell(&image_script(&drive.vhdx)));
        said.ok().and_then(|said| image(&said))
    };
    // One that still runs would make Windows drop this run.
    let _ = schtasks("/End");
    let before = image_now();
    let detached = match before {
        Some(Image::Attached(Some(at))) if detach => machine
            .hold(at)
            .is_some_and(|_held| on_image("Dismount-DiskImage").is_ok()),
        _ => false,
    };
    let asked = || {
        let said = machine.run(&powershell(&state_script(task)))?;
        state(&said).ok_or_else(|| format!("couldn't read the task's state: {said:?}"))
    };
    let log = log_path(drive);
    let noted = machine.log(&log).len();
    let run = || {
        let (_, before, _) = asked()?;
        schtasks("/Run")?;
        let mut last = "it still ran after 10 minutes".to_owned();
        for _ in 0..POLLS {
            machine.wait(POLL);
            match asked() {
                // Queued or running, or not started yet.
                Ok((2 | 4, ..)) => {}
                Ok((_, ran, _)) if ran == before => {}
                Ok((.., 0)) => return ours().map(|_| ()),
                Ok((.., status)) => return Err(format!("the task ended with status {status}")),
                Err(error) => last = error,
            }
        }
        Err(last)
    };
    match run() {
        Ok(()) if detached || before == Some(Image::Detached) => {
            Ok(format!("SYSTEM mounted it as {letter}:"))
        }
        Ok(()) if before == Some(Image::Attached(Some(letter))) => Ok(format!(
            "the task ran and found the drive in place: {letter}: is in use, so it stayed \
             attached, and SYSTEM's own mount of it is untried until Windows starts again"
        )),
        Ok(()) => Ok(format!(
            "the task ran, and {letter}: is the drive's, but the drive wasn't detached first, so \
             SYSTEM's own mount of it is untried until Windows starts again"
        )),
        Err(why) => {
            let logged = machine.log(&log);
            // Shorter than before: the task emptied it, as it does past 1 MB.
            let new = logged.get(noted..).unwrap_or(&logged);
            let reason = match last_failure(new) {
                Some(last) => format!("{last} ({why}; see {})", log.display()),
                None => format!("{why}; it logged no failure in {}", log.display()),
            };
            let back = detached && !matches!(image_now(), Some(Image::Attached(_)));
            if back && let Err(error) = on_image("Mount-DiskImage -StorageType VHDX") {
                return Err(format!("{reason}; attaching it again failed too: {error}"));
            }
            Err(reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::work_drive::save_record;
    use crate::work_drive::tests::{made_drive, recorded};
    use crate::work_folders::fake::Fake;

    /// Stand-ins for what the task's script runs, which say what they were asked: a disk image
    /// that mounts after `$fails` failures, with a data partition of letter `$letter`.
    const STAND_INS: &str = r"
function Say($what) { [Console]::Out.WriteLine($what) };
function Get-DiskImage($ImagePath) { [pscustomobject]@{ Attached = $global:attached; Number = 7 } };
function Mount-DiskImage($ImagePath, $StorageType) {
  Say ('mount ' + $StorageType);
  if ($global:fails -gt 0) { $n = $global:fails--; throw ('The disk is busy, ' + $n + [char]10 + 'more.') };
  $global:attached = $true };
function Get-Partition($DiskNumber, $PartitionNumber) {
  if ($DiskNumber -ne 7) { throw 'another disk' };
  if (-not $PartitionNumber) { [pscustomobject]@{ PartitionNumber = 1; DriveLetter = [char]0;
    GptType = '{e3c9e316-0b5c-4db8-817d-f92df00215ae}' } };
  [pscustomobject]@{ PartitionNumber = 2; DriveLetter = $global:letter;
    GptType = '{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}' } };
function Set-Partition($DiskNumber, $PartitionNumber, $NewDriveLetter) {
  Say ('letter ' + $NewDriveLetter + ' for ' + $PartitionNumber); $global:letter = [char]$NewDriveLetter };
function Start-Sleep($Seconds) { Say ('sleep ' + $Seconds) };
function icacls { };
";

    /// Runs `script` with [`STAND_INS`], the disk image as `attached`, `letter` and `fails` say.
    /// None where there is no PowerShell.
    fn with_stand_ins(
        attached: bool,
        letter: &str,
        fails: u32,
        script: &str,
    ) -> Option<std::process::Output> {
        let prelude = format!(
            "$global:attached = ${attached}; $global:letter = {letter}; $global:fails = {fails};"
        );
        let program = if cfg!(windows) { "powershell" } else { "pwsh" };
        let ran = std::process::Command::new(program)
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("{prelude}{STAND_INS}{script}"))
            .output();
        match ran {
            Err(error) if !cfg!(windows) && std::env::var_os("CI").is_none() => {
                eprintln!("skipped: {program}: {error}");
                None
            }
            ran => Some(ran.unwrap()),
        }
    }

    /// Runs the task's own script with [`STAND_INS`]: its exit status, what the stand-ins were
    /// asked and what it logged, without the times. None where there is no PowerShell.
    fn run_script(attached: bool, letter: &str, fails: u32) -> Option<(i32, Vec<String>, String)> {
        let dir = tempfile::tempdir().unwrap();
        let drive = made_drive(&dir.path().join("it's a drive.vhdx"));
        let script = script_lines(&drive).join(" ");
        let ran = with_stand_ins(attached, letter, fails, &script)?;
        let said = String::from_utf8_lossy(&ran.stdout);
        let asked = said.lines().map(|line| line.trim().to_owned()).collect();
        let log = std::fs::read_to_string(log_path(&drive)).unwrap_or_default();
        let log = log.lines().map(|line| {
            let (time, rest) = line.split_once("Z ").expect("a time first");
            assert_eq!(time.len(), "2026-01-02T03:04:05".len(), "{line}");
            format!("{rest}\n")
        });
        Some((ran.status.code().unwrap(), asked, log.collect()))
    }

    /// #5056: the script the task runs mounts the drive at once or after tries that fail, 15
    /// seconds apart, 20 at most, and logs each failure with its reason; it gives an attached
    /// drive its letter when it has none or another, leaves one with its letter alone, and
    /// says it is done only then.
    #[test]
    fn the_mount_script_tries_again_logs_each_failure_and_ends_well_only_with_the_letter() {
        let failures = |count: u32, of: u32| -> String {
            (1..=count)
                .map(|n| format!("try {n} of 20: The disk is busy, {} more.\n", of + 1 - n))
                .collect()
        };
        let tries = |failed: usize| ["mount VHDX", "sleep 15"].repeat(failed);
        let mut fourth = tries(3);
        fourth.push("mount VHDX");
        let mut never = tries(20);
        never.pop();
        for (what, attached, letter, fails, status, asked, log) in [
            (
                "at once",
                false,
                "'W'",
                0,
                0,
                vec!["mount VHDX"],
                String::new(),
            ),
            (
                "at the fourth try",
                false,
                "'W'",
                3,
                0,
                fourth,
                failures(3, 3),
            ),
            ("never", false, "'W'", 99, 1, never, failures(20, 99)),
            ("attached", true, "'W'", 0, 0, vec![], String::new()),
            (
                "no letter",
                true,
                "[char]0",
                0,
                0,
                vec!["letter W for 2"],
                String::new(),
            ),
            (
                "another letter",
                true,
                "'E'",
                0,
                0,
                vec!["letter W for 2"],
                String::new(),
            ),
        ] {
            let Some(ran) = run_script(attached, letter, fails) else {
                return;
            };
            let asked: Vec<String> = asked.into_iter().map(str::to_owned).collect();
            assert_eq!(ran, (status, asked, log), "{what}");
        }
    }

    /// #5056: the task's definition starts it half a minute after Windows and at each sign-in,
    /// as SYSTEM, on battery too and when a start was missed, and holds the script as one
    /// argument, with what XML and Task Scheduler would read escaped or absent.
    #[test]
    fn the_mount_task_starts_with_windows_and_at_sign_in_also_on_battery() {
        let drive = made_drive(Path::new(r"C:\Dev & Drives\it's.vhdx"));
        let powershell = Path::new(r"C:\Windows\powershell.exe");
        let xml = definition(&drive, powershell);
        let flat: String = xml.split_whitespace().collect();
        for want in [
            "<BootTrigger><Enabled>true</Enabled><Delay>PT30S</Delay></BootTrigger>",
            "<LogonTrigger><Enabled>true</Enabled></LogonTrigger>",
            "<UserId>S-1-5-18</UserId>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<StartWhenAvailable>true</StartWhenAvailable>",
            r"<Command>C:\Windows\powershell.exe</Command>",
            r"$image='C:\Dev&amp;Drives\it''s.vhdx';",
            r"$log='C:\Dev&amp;Drives\mount.log';",
        ] {
            assert!(flat.contains(want), "{want} in\n{xml}");
        }
        assert_eq!(outdated(&drive, powershell, &xml), None);
        let script = script_lines(&drive).join(" ");
        assert!(
            !script.contains(['"', '%', '<', '>']) && !script.contains("$("),
            "{script}"
        );
    }

    /// #5056: a task is the setup's only when all that starts it and all it runs are: Windows'
    /// own PowerShell, with the whole script and its paths' spaces, half a minute after Windows
    /// starts. Windows may leave out what is its default, add settings and print a path's
    /// letters as others.
    #[test]
    fn a_task_that_runs_or_starts_otherwise_than_the_setups_was_changed() {
        let powershell = powershell_path(Path::new(r"C:\Windows"));
        let drive = made_drive(Path::new(r"C:\Dev Drives\work.vhdx"));
        let xml = definition(&drive, &powershell);
        let replaced = |from: &str, to: &str| {
            assert!(xml.contains(from), "{from}");
            xml.replace(from, to)
        };
        let program = powershell.to_string_lossy();
        let two_programs = "    </Exec>\n    <Exec><Command>calc.exe</Command></Exec>\n";
        for changed in [
            replaced(&program, r"C:\Users\me\powershell.exe"),
            replaced("-Command \"", "-Command \"exit 0; "),
            replaced("exit 1\"", "exit 1\" more"),
            replaced("-NoProfile ", ""),
            replaced("      <Delay>PT30S</Delay>\n", ""),
            replaced("PT30S", "PT30M"),
            replaced(r"C:\Dev Drives\work.vhdx", r"C:\DevDrives\work.vhdx"),
            replaced("    </Exec>\n", two_programs),
            replaced("<LogonTrigger>", "<LogonTrigger><UserId>me</UserId>"),
            replaced("<UserId>S-1-5-18<", "<UserId>S-1-5-19<"),
            replaced("<Enabled>true<", "<Enabled>false<"),
            replaced("PT10M", "PT1S"),
            replaced("    <ExecutionTimeLimit>PT10M</ExecutionTimeLimit>\n", ""),
        ] {
            let found = outdated(&drive, &powershell, &changed);
            assert!(
                found.is_some_and(|why| why.contains("was changed")),
                "{changed}"
            );
        }

        let defaults = replaced("      <Enabled>true</Enabled>\n", "")
            .replace("<LogonTrigger>\n    </LogonTrigger>", "<LogonTrigger />")
            .replace("<Settings>", "<Settings><Priority>7</Priority>")
            .replace('\'', "&apos;")
            .replace('\n', "\r\n");
        assert!(defaults.contains("<LogonTrigger />"), "{defaults}");
        assert_eq!(outdated(&drive, &powershell, &defaults), None);

        let drive = made_drive(Path::new(r"C:\Büro\日本\work.vhdx"));
        let xml = definition(&drive, &powershell);
        for (from, to, same) in [
            ("ü", "ü", true),
            ("ü", "?", true),
            ("日本", "\u{fffd}{\u{fffd}\\", true),
            ("Büro", "Buero", true),
            ("Büro", "Bro", false),
            ("work.vhdx", "other.vhdx", false),
        ] {
            let found = outdated(&drive, &powershell, &xml.replace(from, to));
            assert_eq!(found.is_none(), same, "{from} as {to}");
        }
    }

    /// A machine whose task, when run, ends with `status`, mounting the drive if 0, or logs
    /// `logs`: what it was asked, by the program or cmdlet.
    struct FakeTrial {
        attached: Cell<bool>,
        /// The letter of the disk image's partition.
        letter: Cell<Option<char>>,
        /// Windows doesn't say what the disk image is.
        unread: bool,
        /// The letter of the volume that was locked.
        held: Cell<Option<char>>,
        used: bool,
        /// Another volume has the letter once the task ran.
        other_volume: bool,
        status: u32,
        logs: &'static str,
        log: RefCell<String>,
        ran: Cell<u32>,
        polls: Cell<u32>,
        asked: RefCell<Vec<&'static str>>,
    }

    impl FakeTrial {
        fn new(status: u32, logs: &'static str) -> Self {
            Self {
                attached: Cell::new(true),
                letter: Cell::new(Some('W')),
                unread: false,
                held: Cell::new(None),
                used: false,
                other_volume: false,
                status,
                logs,
                log: RefCell::new("2026-01-01T00:00:00Z try 20 of 20: a stale reason\n".into()),
                ran: Cell::new(0),
                polls: Cell::new(0),
                asked: RefCell::default(),
            }
        }
    }

    impl Trial for FakeTrial {
        fn run(&self, command: &OsCommand) -> Result<String, String> {
            let text = command.args.join(" ");
            let known = ["/End", "/Run", "Dismount-DiskImage", "Mount-DiskImage"];
            let Some(asked) = known.into_iter().find(|known| text.contains(known)) else {
                if text.contains("Get-ScheduledTask ") {
                    // Running at the first look after the start.
                    let running = self.ran.get() > 0 && self.polls.replace(1) == 0;
                    let state = if running { 4 } else { 3 };
                    return Ok(format!("{state} {} {}", self.ran.get(), self.status));
                }
                if text.contains("'detached'") {
                    let code = self.letter.get().map_or(0, u32::from);
                    return match (self.unread, self.attached.get()) {
                        (true, _) => Err("The storage service is busy.".into()),
                        (_, true) => Ok(format!("attached\r\n{code}\r\n")),
                        (_, false) => Ok("detached\r\n".into()),
                    };
                }
                assert!(
                    text.contains("is not a partition of the disk image"),
                    "{text}"
                );
                let ours = self.attached.get()
                    && self.letter.get() == Some('W')
                    && !(self.other_volume && self.ran.get() > 0);
                return ours
                    .then(String::new)
                    .ok_or_else(|| "W: is another volume".into());
            };
            self.asked.borrow_mut().push(asked);
            match asked {
                "/Run" => {
                    self.ran.set(self.ran.get() + 1);
                    if self.status == 0 {
                        self.attached.set(true);
                        self.letter.set(Some('W'));
                    }
                    self.log.borrow_mut().push_str(self.logs);
                }
                "Dismount-DiskImage" => self.attached.set(false),
                "Mount-DiskImage" => self.attached.set(true),
                _ => {}
            }
            Ok(String::new())
        }

        fn hold(&self, letter: char) -> Option<Box<dyn Any>> {
            self.held.set(Some(letter));
            (!self.used).then(|| Box::new(()) as Box<dyn Any>)
        }

        fn log(&self, _path: &Path) -> Vec<u8> {
            self.log.borrow().clone().into_bytes()
        }

        fn wait(&self, duration: Duration) {
            assert_eq!(duration, POLL);
        }
    }

    /// #5056: the setup's try detaches the drive and has SYSTEM mount it, waits until the task
    /// ended, and never detaches a drive in use or one it is told to leave, which it says.
    #[test]
    fn the_try_of_the_task_detaches_only_a_drive_nothing_uses() {
        let drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        let free = FakeTrial::new(0, "");
        assert_eq!(
            try_task(&free, &drive, true).unwrap(),
            "SYSTEM mounted it as W:"
        );
        assert_eq!(*free.asked.borrow(), ["/End", "Dismount-DiskImage", "/Run"]);
        assert_eq!(free.polls.get(), 1, "waited while it ran");
        for (used, detach) in [(true, true), (false, false)] {
            let kept = FakeTrial {
                used,
                ..FakeTrial::new(0, "")
            };
            let said = try_task(&kept, &drive, detach).unwrap();
            assert!(said.contains("so it stayed attached"), "{said}");
            assert_eq!(*kept.asked.borrow(), ["/End", "/Run"]);
        }
    }

    /// #5056: a disk image attached by another letter is detached by that one, once nothing uses
    /// it, for SYSTEM to mount it. One that stayed attached, or may have, isn't said to be
    /// SYSTEM's mount.
    #[test]
    fn the_try_of_the_task_detaches_the_image_by_its_own_letter_or_says_it_is_untried() {
        let drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        let at = |letter: Option<char>, status: u32| FakeTrial {
            letter: Cell::new(letter),
            ..FakeTrial::new(status, "")
        };
        let detached = FakeTrial {
            attached: Cell::new(false),
            ..FakeTrial::new(0, "")
        };
        let used = FakeTrial {
            used: true,
            ..at(Some('E'), 0)
        };
        let unread = FakeTrial {
            unread: true,
            ..at(Some('W'), 0)
        };
        let tried = &["/End", "Dismount-DiskImage", "/Run"][..];
        let only_ran = &["/End", "/Run"][..];
        for (what, machine, held, asked, mounted) in [
            ("another letter", at(Some('E'), 0), Some('E'), tried, true),
            ("not attached", detached, None, only_ran, true),
            ("in use by another letter", used, Some('E'), only_ran, false),
            ("no letter", at(None, 0), None, only_ran, false),
            ("Windows didn't say", unread, None, only_ran, false),
        ] {
            let said = try_task(&machine, &drive, true).unwrap();
            assert_eq!(machine.held.get(), held, "{what}");
            assert_eq!(*machine.asked.borrow(), asked, "{what}");
            assert_eq!(said == "SYSTEM mounted it as W:", mounted, "{what}: {said}");
            assert_eq!(
                said.contains("is untried until"),
                !mounted,
                "{what}: {said}"
            );
        }

        let fails = at(Some('E'), 1);
        try_task(&fails, &drive, true).unwrap_err();
        assert!(fails.attached.get(), "attached again");
    }

    /// #5056: what PowerShell prints of the disk image is read as what it is, with its data
    /// partition's letter and not the reserved one's.
    #[test]
    fn the_disk_image_is_read_with_its_data_partitions_letter() {
        let script = image_script(Path::new(r"C:\it's a drive.vhdx"));
        for (attached, letter, want) in [
            (false, "'W'", Image::Detached),
            (true, "[char]'E'", Image::Attached(Some('E'))),
            (true, "[char]0", Image::Attached(None)),
        ] {
            let Some(ran) = with_stand_ins(attached, letter, 0, &script) else {
                return;
            };
            let said = String::from_utf8_lossy(&ran.stdout);
            assert_eq!(image(&said), Some(want), "{ran:?}");
        }
        let two = image("attached\n69\n70\n");
        assert_eq!(two, Some(Image::Attached(None)), "no one letter to lock");
        for unclear in ["", "attached E", "busy"] {
            assert_eq!(image(unclear), None, "{unclear}");
        }
    }

    /// #5056: a task that started isn't one that worked: the try fails with the reason this run
    /// logged, never an earlier run's, and attaches the drive again; and it fails when the task
    /// says it is done but the letter is another volume's.
    #[test]
    fn the_try_of_the_task_fails_with_the_reason_this_run_logged() {
        let drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        let fails = FakeTrial::new(
            1,
            "2026-01-02T00:00:00Z try 20 of 20: The file is locked.\n",
        );
        let why = try_task(&fails, &drive, true).unwrap_err();
        assert!(
            why.starts_with("2026-01-02T00:00:00Z try 20 of 20: The file is locked."),
            "{why}"
        );
        assert!(fails.attached.get(), "attached again");
        let silent = FakeTrial::new(1, "");
        let why = try_task(&silent, &drive, true).unwrap_err();
        assert!(why.contains("status 1; it logged no failure"), "{why}");
        assert!(!why.contains("stale"), "{why}");
        let other = FakeTrial {
            other_volume: true,
            ..FakeTrial::new(0, "")
        };
        let why = try_task(&other, &drive, true).unwrap_err();
        assert!(why.contains("W: is another volume"), "{why}");
    }

    /// #5056: a ReFS volume on the drive's letter isn't called the setup's drive while the
    /// record doesn't say which volume that is: doctor says it couldn't verify it.
    #[test]
    fn doctor_says_it_couldnt_verify_a_drive_whose_volume_isnt_recorded() {
        let home = tempfile::tempdir().unwrap();
        let drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        save_record(home.path(), &recorded(&drive, Path::new(r"W:\proofkin"))).unwrap();
        let xml = definition(&drive, &powershell_path(Path::new(r"C:\Windows")));
        let facts = Fake::new(Os::Windows)
            .var("SystemRoot", r"C:\Windows")
            .answer_prefix("schtasks /Query", Ok(&xml))
            .exists(&[r"W:\"])
            .volume(r"W:\", r"W:\", "ReFS")
            .volume_id(r"\\?\Volume{2}\");
        let no_log = |_: &Path| Err(std::io::ErrorKind::NotFound.into());
        let found = finding(home.path(), "p", &facts, &no_log).unwrap();
        assert_eq!(found.status, Status::Miss, "{}", found.detail);
        for want in [
            "couldn't verify that W: is the setup's drive",
            "Fix: proofkin setup work-drive --profile p",
        ] {
            assert!(found.detail.contains(want), "{want} in {}", found.detail);
        }
    }

    /// #5056: doctor names an earlier release's task though the drive is mounted, by its
    /// definition or, when it can't be read, the setup's record; one that was changed or is
    /// gone; a drive that isn't mounted; and the last failure in the log, with the command that
    /// repairs it.
    #[test]
    fn doctor_names_an_earlier_releases_mount_task_and_the_last_failure() {
        let home = tempfile::tempdir().unwrap();
        let mut drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        let id = r"\\?\Volume{1}\";
        drive.volume = Some(id.to_owned());
        let xml = definition(&drive, &powershell_path(Path::new(r"C:\Windows")));
        let boot_only = xml.replace("LogonTrigger", "OtherTrigger");
        let on_mains = xml.replace("OnBatteries>false", "OnBatteries>true");
        let other_script = xml.replace("$try -le 20", "$try -le 1");
        let earlier = on_mains.replace("<Version>1</Version>", "");
        let changed = "was changed since";
        let failed = |said: &str| Err(ToolError::Failed(said.to_owned()));
        let denied = || failed("ERROR: Access is denied.");
        let gone = || failed("ERROR: The system cannot find the file specified.");
        let log = b"2026-01-01T00:00:00Z try 1 of 20: old\n2026-01-02T00:00:00Z try 2 of 20: new\n";
        for (version, answer, there, status, want) in [
            (1, Ok(xml.as_str()), true, Status::Ok, "W: is mounted"),
            (1, denied(), true, Status::Ok, "W: is mounted"),
            (0, denied(), true, Status::Miss, "an earlier release's"),
            (0, gone(), true, Status::Miss, "an earlier release's"),
            (1, gone(), true, Status::Miss, "task isn't there"),
            (1, Ok(&earlier), true, Status::Miss, "an earlier release's"),
            (1, Ok(&boot_only), true, Status::Miss, changed),
            (1, Ok(&on_mains), true, Status::Miss, changed),
            (1, Ok(&other_script), true, Status::Miss, changed),
            (
                1,
                Ok(xml.as_str()),
                false,
                Status::Miss,
                "isn't mounted as W:",
            ),
        ] {
            drive.task_version = version;
            save_record(home.path(), &recorded(&drive, Path::new(r"W:\proofkin"))).unwrap();
            let mut facts = Fake::new(Os::Windows)
                .var("SystemRoot", r"C:\Windows")
                .answer_prefix("schtasks /Query", answer);
            if there {
                let mounted = facts.exists(&[r"W:\"]).volume(r"W:\", r"W:\", "ReFS");
                facts = mounted.volume_id(id);
            }
            let found = finding(home.path(), "p", &facts, &|path| {
                assert_eq!(path, Path::new(r"C:\D\mount.log"));
                Ok(log.to_vec())
            })
            .unwrap();
            assert_eq!(found.status, status, "{}", found.detail);
            let fix = found
                .detail
                .contains("Fix: proofkin setup work-drive --profile p");
            assert_eq!(fix, status == Status::Miss, "{}", found.detail);
            for want in [want, "mount.log: 2026-01-02T00:00:00Z try 2 of 20: new"] {
                assert!(found.detail.contains(want), "{want} in {}", found.detail);
            }
        }
    }
}
