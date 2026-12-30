use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use super::{
    Settings, Status, is_supervising, profile_args, read_settings, remove, restart_path,
    settings_path,
};
use crate::Profile;
use crate::profile::env_setting_os;
use crate::store::{FileLock, write_atomic_private};

#[cfg(test)]
mod tests;

// Render each entry independently of the current OS, including in tests.
enum Platform {
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Windows(String),
    Linux,
    #[cfg_attr(not(any(unix, test)), allow(dead_code))]
    Mac(u32),
}

pub(super) struct Scheduler {
    platform: Platform,
    program: PathBuf,
    home: PathBuf,
    windows_stop_timeout: Duration,
}

impl Scheduler {
    pub(super) fn current() -> Result<Self> {
        let platform = match std::env::consts::OS {
            #[cfg(windows)]
            "windows" => Platform::Windows(super::windows::current_user()?),
            "linux" => Platform::Linux,
            #[cfg(unix)]
            "macos" => Platform::Mac(unsafe { libc::geteuid() }),
            _ => bail!("sign-in services are supported on Windows, Linux and macOS"),
        };
        let (setting, program, home_var) = match &platform {
            Platform::Windows(_) => ("SCHTASKS", "schtasks", "USERPROFILE"),
            Platform::Linux => ("SYSTEMCTL", "systemctl", "HOME"),
            Platform::Mac(_) => ("LAUNCHCTL", "launchctl", "HOME"),
        };
        let home = std::env::var_os(home_var)
            .filter(|value| !value.is_empty())
            .with_context(|| format!("could not find your home folder ({home_var})"))?;
        Ok(Self {
            platform,
            program: env_setting_os(setting).map_or_else(|| program.into(), PathBuf::from),
            home: home.into(),
            windows_stop_timeout: Duration::from_secs(10),
        })
    }

    pub(super) fn install(&self, profile: &Profile, exe: &Path, settings: Settings) -> Result<()> {
        ensure!(
            profile.exists()?,
            "profile '{}' does not exist",
            profile.name
        );
        let path = settings_path(profile);
        let _lock = FileLock::acquire(&path)?;
        let name = self.name(profile);
        let entry = self.entry_path(profile);
        let dir = std::path::absolute(&profile.dir)?;
        let body = self.platform.render(exe, &profile.name, &dir)?;
        self.stop(profile, &name, &entry)?;
        // The scheduler may start the program as soon as the entry is registered.
        write_atomic_private(&path, &serde_json::to_vec_pretty(&settings)?)?;
        write_atomic_private(&entry, &body)?;
        match &self.platform {
            Platform::Windows(_) => {
                self.run(&[
                    OsStr::new("/Create"),
                    OsStr::new("/TN"),
                    OsStr::new(&name),
                    OsStr::new("/XML"),
                    entry.as_os_str(),
                    OsStr::new("/F"),
                ])?;
                self.run(&["/Run", "/TN", &name])?;
            }
            Platform::Linux => self.run(&["--user", "enable", "--now", &name])?,
            Platform::Mac(uid) => self.run(&[
                OsStr::new("bootstrap"),
                OsStr::new(&format!("gui/{uid}")),
                entry.as_os_str(),
            ])?,
        }
        Ok(())
    }

    pub(super) fn status(&self, profile: &Profile) -> Result<Status> {
        let installed = self.installed(&self.name(profile))?;
        Ok(Status {
            installed,
            args: read_settings(&settings_path(profile))?.map(|settings| settings.args),
            running: profile.is_running(),
            opens_window: installed
                && matches!(self.platform, Platform::Windows(_))
                && windows_entry_opens_window(&self.entry_path(profile))?,
        })
    }

    pub(super) fn uninstall(&self, profile: &Profile) -> Result<()> {
        let path = settings_path(profile);
        let _lock = profile
            .dir
            .is_dir()
            .then(|| FileLock::acquire(&path))
            .transpose()?;
        let name = self.name(profile);
        let entry = self.entry_path(profile);
        match &self.platform {
            Platform::Windows(_) if self.installed(&name)? => {
                self.end_windows_task(profile, &name)?;
                self.run(&["/Delete", "/TN", &name, "/F"])?;
            }
            Platform::Linux if entry.try_exists()? || self.installed(&name)? => {
                self.run(&["--user", "disable", "--now", &name])?;
                remove(&entry)?;
                self.run(&["--user", "daemon-reload"])?;
            }
            Platform::Mac(uid) if self.installed(&name)? => {
                self.run(&["bootout", &format!("gui/{uid}/{name}")])?;
            }
            _ => {}
        }
        remove(&entry)?;
        remove(&restart_path(profile))?;
        remove(&path)
    }

    fn name(&self, profile: &Profile) -> String {
        let sep = char::from(0x5c);
        match self.platform {
            Platform::Windows(_) => format!("{sep}Proofkin{sep}{}", profile.name),
            Platform::Linux => format!("proofkin-{}.service", profile.name),
            Platform::Mac(_) => format!("dev.proofkin.{}", profile.name),
        }
    }

    fn entry_path(&self, profile: &Profile) -> PathBuf {
        match self.platform {
            Platform::Windows(_) => profile.dir.join("service-task.xml"),
            Platform::Linux => self
                .home
                .join(".config")
                .join("systemd")
                .join("user")
                .join(self.name(profile)),
            Platform::Mac(_) => self
                .home
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{}.plist", self.name(profile))),
        }
    }

    fn installed(&self, name: &str) -> Result<bool> {
        let output = match &self.platform {
            Platform::Windows(_) => self.output(&["/Query", "/TN", name])?,
            Platform::Linux => self.output(&["--user", "is-enabled", name])?,
            Platform::Mac(uid) => self.output(&["print", &format!("gui/{uid}/{name}")])?,
        };
        if output.status.success() {
            return Ok(true);
        }
        let code = output.status.code();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let absent = match self.platform {
            // schtasks returns 1 for an unknown task, with a localized error.
            Platform::Windows(_) => code == Some(1),
            Platform::Linux => {
                matches!(stdout.trim(), "not-found" | "disabled" | "masked")
                    || stderr.contains("No such file or directory") && stderr.contains("unit file")
            }
            Platform::Mac(_) => code == Some(113) || stderr.contains("Could not find service"),
        };
        if absent {
            Ok(false)
        } else {
            Err(self.command_error(&output)).with_context(|| format!("checking {name}"))
        }
    }

    fn stop(&self, profile: &Profile, name: &str, path: &Path) -> Result<()> {
        match &self.platform {
            Platform::Windows(_) if self.installed(name)? => self.end_windows_task(profile, name),
            Platform::Linux if path.try_exists()? || self.installed(name)? => {
                self.run(&["--user", "stop", name])
            }
            Platform::Mac(uid) if self.installed(name)? => {
                self.run(&["bootout", &format!("gui/{uid}/{name}")])
            }
            _ => Ok(()),
        }
    }

    fn end_windows_task(&self, profile: &Profile, name: &str) -> Result<()> {
        let output = self.output(&["/End", "/TN", name])?;
        // /End can return 1 for an idle task. Even on success, the supervisor
        // can take a moment to exit after its console host stops.
        if !output.status.success() && output.status.code() != Some(1) {
            return Err(self.command_error(&output));
        }
        let deadline = Instant::now() + self.windows_stop_timeout;
        while is_supervising(profile)? {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "the sign-in service for profile '{}' is still running; stop it and try again",
                profile.name
            );
            std::thread::sleep(remaining.min(Duration::from_millis(100)));
        }
        Ok(())
    }

    fn output(&self, args: &[impl AsRef<OsStr>]) -> Result<Output> {
        let mut command = Command::new(&self.program);
        Command::env(&mut command, "LC_ALL", "C");
        command
            .args(args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {}", self.program.display()))
    }

    fn command_error(&self, output: &Output) -> anyhow::Error {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::anyhow!(
            "{} failed ({}): {}",
            self.program.display(),
            output.status,
            if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            }
        )
    }

    fn run(&self, args: &[impl AsRef<OsStr>]) -> Result<()> {
        let output = self.output(args)?;
        if !output.status.success() {
            return Err(self.command_error(&output));
        }
        Ok(())
    }
}

impl Platform {
    fn render(&self, exe: &Path, name: &str, dir: &Path) -> Result<Vec<u8>> {
        fn path_text(path: &Path) -> Result<&str> {
            let text = path
                .to_str()
                .context("the sign-in entry needs Unicode paths")?;
            ensure!(
                !text.chars().any(char::is_control),
                "a sign-in path contains a control character"
            );
            Ok(text)
        }
        let exe = path_text(exe)?;
        let dir = path_text(dir)?;
        let mut args = vec!["service".to_owned(), "run".to_owned()];
        args.extend(profile_args(name));
        Ok(match self {
            Self::Windows(user) => {
                // schtasks /Create /XML expects UTF-16 LE with a byte order mark.
                let xml = task_xml(exe, &args.join(" "), dir, user);
                let mut bytes = vec![0xff, 0xfe];
                bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
                bytes
            }
            Self::Linux => user_unit(exe, &args.join(" "), dir).into_bytes(),
            Self::Mac(_) => launch_agent(exe, &args, dir, name).into_bytes(),
        })
    }
}

fn windows_entry_opens_window(path: &Path) -> Result<bool> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let bytes = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(&bytes);
    let (words, remainder) = bytes.as_chunks();
    ensure!(
        remainder.is_empty(),
        "incomplete UTF-16 code unit in {}",
        path.display()
    );
    let words: Vec<_> = words.iter().copied().map(u16::from_le_bytes).collect();
    let xml = String::from_utf16(&words).with_context(|| format!("reading {}", path.display()))?;
    let sep = char::from(0x5c);
    let conhost = xml
        .split_once("<Command>")
        .and_then(|(_, rest)| rest.split_once("</Command>"))
        .and_then(|(command, _)| command.trim().rsplit([sep, '/']).next())
        .is_some_and(|name| name.eq_ignore_ascii_case("conhost.exe"));
    Ok(!conhost)
}

fn task_xml(exe: &str, args: &str, dir: &str, user: &str) -> String {
    const NAMESPACE: &str = concat!("http:", "//schemas.microsoft.com/windows/2004/02/mit/task");
    let sep = char::from(0x5c);
    let args = quick_xml::escape::escape(format!(r#"--headless "{exe}" {args}"#));
    let dir = quick_xml::escape::escape(dir);
    let user = quick_xml::escape::escape(user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="{NAMESPACE}">
  <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Owner">
    <UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Owner"><Exec>
    <Command>%SystemRoot%{sep}System32{sep}conhost.exe</Command>
    <Arguments>{args}</Arguments>
    <WorkingDirectory>{dir}</WorkingDirectory>
  </Exec></Actions>
</Task>
"#
    )
}

/// `KillMode=mixed`: a stop asks only the supervisor to end, which asks the agent, and then lets
/// a gh that renews a sign-in finish. systemd kills what is left once the supervisor has ended,
/// or after `TimeoutStopSec`: the 2 minutes the supervisor waits for gh, and one for the agent.
fn user_unit(exe: &str, args: &str, dir: &str) -> String {
    let slash = char::from(0x5c);
    let mut quoted = String::new();
    for c in exe.chars() {
        if c == slash || c == '"' {
            quoted.push(slash);
        } else if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    let dir = dir.replace('%', "%%");
    format!(
        r#"[Unit]
Description=Proofkin agent

[Service]
WorkingDirectory={dir}
ExecStart="{quoted}" {args}
Restart=on-failure
KillMode=mixed
TimeoutStopSec=180

[Install]
WantedBy=default.target
"#
    )
}

fn launch_agent(exe: &str, args: &[String], dir: &str, name: &str) -> String {
    let args: String = std::iter::once(exe)
        .chain(args.iter().map(String::as_str))
        .map(|arg| format!("<string>{}</string>", quick_xml::escape::escape(arg)))
        .collect();
    let dir = quick_xml::escape::escape(dir);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.proofkin.{name}</string>
  <key>ProgramArguments</key><array>{args}</array>
  <key>WorkingDirectory</key><string>{dir}</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
</dict></plist>
"#
    )
}
