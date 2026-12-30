use std::fs;

use super::*;

const FAKE: &str = r#"
const fs = require('node:fs');
const path = require('node:path');
const args = process.argv.slice(2);
const action = args[0] === '--user' ? args[1] : args[0];
const installed = path.join(__dirname, 'installed');
fs.appendFileSync(path.join(__dirname, 'calls.jsonl'), JSON.stringify(args) + String.fromCharCode(10));
if (['/Create', 'enable', 'bootstrap'].includes(action)) {
  if (action === '/Create') fs.accessSync(args[4]);
  if (action === 'bootstrap') fs.accessSync(args[2]);
  fs.writeFileSync(installed, 'yes');
} else if (['/Delete', 'disable', 'bootout'].includes(action)) {
  fs.unlinkSync(installed);
} else if (['/Query', 'is-enabled', 'print'].includes(action)) {
  if (action === 'is-enabled') console.log(fs.existsSync(installed) ? 'enabled' : 'not-found');
  if (!fs.existsSync(installed)) process.exitCode = action === 'print' ? 113 : 1;
} else if (!['/Run', '/End', 'stop', 'daemon-reload'].includes(action)) {
  console.error('unexpected scheduler command', args);
  process.exitCode = 2;
}
"#;

fn fake_scheduler(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        fs::write(home.join("scheduler.cjs"), FAKE).unwrap();
        let shim = home.join("scheduler.cmd");
        let lines = ["@echo off", r#"node "%~dp0scheduler.cjs" %*"#, ""];
        let crlf = String::from_iter([char::from(13), char::from(10)]);
        fs::write(&shim, lines.join(&crlf)).unwrap();
        shim
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let script = home.join("scheduler");
        let contents = format!("#!/usr/bin/env node{FAKE}");
        fs::write(&script, contents).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        script
    }
}

fn setup(platform: Platform) -> (tempfile::TempDir, Scheduler, Profile) {
    let home = tempfile::tempdir().unwrap();
    let scheduler = Scheduler {
        platform,
        program: fake_scheduler(home.path()),
        home: home.path().to_path_buf(),
        windows_stop_timeout: Duration::from_millis(20),
    };
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    (home, scheduler, profile)
}

fn exercise(platform: Platform, entry: &str) -> (String, Vec<Vec<String>>, String, PathBuf) {
    let (home, scheduler, profile) = setup(platform);
    let absent = scheduler.status(&profile).unwrap();
    assert!(!absent.installed && !absent.running && absent.args.is_none());
    profile.save().unwrap();
    let exe = home.path().join("Proofkin & 100%").join("proofkin.exe");
    let path = if entry == "service-task.xml" {
        profile.dir.join(entry)
    } else {
        // Joined part by part, so the path has the platform's own separators throughout.
        entry
            .split('/')
            .fold(home.path().to_path_buf(), |path, part| path.join(part))
    };
    let shell_path = std::env::join_paths([home.path().join("shell tools")]).unwrap();
    for port in ["7420", "7421"] {
        let args = ["--ui", "--ui-port", port].map(str::to_owned).to_vec();
        scheduler
            .install(
                &profile,
                &exe,
                Settings {
                    args: args.clone(),
                    working_dir: home.path().to_path_buf(),
                    path: Some(shell_path.clone()),
                },
            )
            .unwrap();
        let saved = read_settings(&settings_path(&profile)).unwrap().unwrap();
        assert_eq!(saved.path.as_ref(), Some(&shell_path));
        let instance = profile.lock_instance().unwrap();
        let active = scheduler.status(&profile).unwrap();
        assert!(active.installed && active.running);
        assert!(!active.opens_window);
        assert_eq!(active.args, Some(args));
        drop(instance);
        assert!(!scheduler.status(&profile).unwrap().running);
    }
    assert!(
        profile
            .clone()
            .delete()
            .unwrap_err()
            .to_string()
            .contains("proofkin service uninstall --profile worker")
    );
    let text = if let Platform::Windows(_) = scheduler.platform {
        let bytes = fs::read(&path).unwrap();
        let bytes = bytes
            .strip_prefix(&[0xff, 0xfe])
            .expect("task XML must start with a UTF-16 LE BOM");
        let (words, remainder) = bytes.as_chunks();
        assert!(remainder.is_empty(), "incomplete UTF-16 code unit");
        let words: Vec<_> = words.iter().copied().map(u16::from_le_bytes).collect();
        String::from_utf16(&words).unwrap()
    } else {
        fs::read_to_string(&path).unwrap()
    };
    assert!(!text.contains("--ui"), "options belong in the profile");
    scheduler.uninstall(&profile).unwrap();
    assert!(!path.exists());
    assert!(!settings_path(&profile).exists());
    let removed = scheduler.status(&profile).unwrap();
    assert!(!removed.installed && !removed.running && removed.args.is_none());
    assert!(
        profile.exists().unwrap(),
        "uninstall does not delete the profile"
    );
    let calls = fs::read_to_string(home.path().join("calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (text, calls, path.to_str().unwrap().to_owned(), exe)
}

fn count(calls: &[Vec<String>], args: &[&str]) -> usize {
    calls.iter().filter(|call| call.as_slice() == args).count()
}

#[test]
fn windows_registers_replaces_queries_and_removes_the_owner_logon_task() {
    let (xml, calls, path, exe) =
        exercise(Platform::Windows("User & Co".into()), "service-task.xml");
    assert!(xml.starts_with(r#"<?xml version="1.0" encoding="UTF-16"?>"#));
    let sep = char::from(0x5c);
    let command = format!("<Command>%SystemRoot%{sep}System32{sep}conhost.exe</Command>");
    let exe = quick_xml::escape::escape(exe.to_str().unwrap());
    let arguments =
        format!("<Arguments>--headless &quot;{exe}&quot; service run --profile worker</Arguments>");
    for fragment in [
        "Proofkin &amp; 100%",
        &command,
        &arguments,
        "<LogonTrigger><UserId>User &amp; Co</UserId></LogonTrigger>",
        "<LogonType>InteractiveToken</LogonType>",
        "<RunLevel>LeastPrivilege</RunLevel>",
        "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
        "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
        "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
        "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
        "<RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>",
    ] {
        assert!(xml.contains(fragment), "missing {fragment}: {xml}");
    }
    let name = &format!("{sep}Proofkin{sep}worker");
    assert_eq!(
        count(&calls, &["/Create", "/TN", name, "/XML", &path, "/F"]),
        2
    );
    assert_eq!(count(&calls, &["/Run", "/TN", name]), 2);
    assert_eq!(count(&calls, &["/End", "/TN", name]), 2);
    assert_eq!(count(&calls, &["/Delete", "/TN", name, "/F"]), 1);
}

fn install_windows_service() -> (tempfile::TempDir, Scheduler, Profile) {
    let (home, scheduler, profile) = setup(Platform::Windows("User".into()));
    profile.save().unwrap();
    scheduler
        .install(
            &profile,
            &home.path().join("proofkin.exe"),
            Settings {
                args: Vec::new(),
                working_dir: home.path().to_path_buf(),
                path: None,
            },
        )
        .unwrap();
    (home, scheduler, profile)
}

#[test]
fn windows_uninstall_keeps_the_task_until_the_supervisor_lock_is_free() {
    let (_home, scheduler, profile) = install_windows_service();
    let lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(profile.dir.join("service-run.lock"))
        .unwrap();
    lock.try_lock().unwrap();

    let error = scheduler.uninstall(&profile).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the sign-in service for profile 'worker' is still running; stop it and try again"
    );
    let entry = scheduler.entry_path(&profile);
    let settings = settings_path(&profile);
    assert!(entry.is_file() && settings.is_file());
    assert!(scheduler.status(&profile).unwrap().installed);

    drop(lock);
    scheduler.uninstall(&profile).unwrap();
    assert!(!entry.exists() && !settings.exists());
    assert!(!scheduler.status(&profile).unwrap().installed);
}

#[test]
fn windows_status_flags_an_older_entry_that_opens_a_window() {
    let (home, scheduler, profile) = install_windows_service();
    let status = scheduler.status(&profile).unwrap();
    assert!(status.installed && !status.opens_window);

    let exe = home.path().join("proofkin.exe");
    let exe = quick_xml::escape::escape(exe.to_str().unwrap());
    let legacy = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task><Actions><Exec>
    <Command>{exe}</Command>
    <Arguments>service run --profile worker</Arguments>
</Exec></Actions></Task>"#
    );
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(legacy.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(scheduler.entry_path(&profile), bytes).unwrap();
    let status = scheduler.status(&profile).unwrap();
    assert!(status.installed && status.opens_window);
}

#[test]
fn linux_enables_replaces_queries_and_removes_the_user_unit() {
    let name = "proofkin-worker.service";
    let (unit, calls, _, _) = exercise(
        Platform::Linux,
        ".config/systemd/user/proofkin-worker.service",
    );
    assert!(unit.contains("Proofkin & 100%%"));
    let exec = unit
        .lines()
        .find(|line| line.starts_with("ExecStart="))
        .unwrap();
    assert!(exec.starts_with(r#"ExecStart=""#));
    assert!(exec.ends_with(r#"proofkin.exe" service run --profile worker"#));
    assert!(unit.lines().any(|line| line == "Restart=on-failure"));
    assert!(unit.lines().any(|line| line == "KillMode=mixed"));
    // Longer than the supervisor waits for a gh that renews a sign-in.
    assert!(unit.lines().any(|line| line == "TimeoutStopSec=180"));
    assert!(unit.lines().any(|line| line == "WantedBy=default.target"));
    assert_eq!(count(&calls, &["--user", "enable", "--now", name]), 2);
    assert_eq!(count(&calls, &["--user", "stop", name]), 1);
    assert_eq!(count(&calls, &["--user", "disable", "--now", name]), 1);
    assert_eq!(count(&calls, &["--user", "daemon-reload"]), 1);
}

#[test]
fn macos_loads_replaces_queries_and_removes_the_launch_agent() {
    let (plist, calls, path, _) = exercise(
        Platform::Mac(501),
        "Library/LaunchAgents/dev.proofkin.worker.plist",
    );
    for fragment in [
        "<key>Label</key><string>dev.proofkin.worker</string>",
        "<key>ProgramArguments</key><array><string>",
        "Proofkin &amp; 100%",
        "proofkin.exe</string><string>service</string><string>run</string><string>--profile</string><string>worker</string></array>",
        "<key>RunAtLoad</key><true/>",
        "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>",
    ] {
        assert!(plist.contains(fragment), "missing {fragment}: {plist}");
    }
    assert_eq!(count(&calls, &["bootstrap", "gui/501", &path]), 2);
    assert_eq!(
        count(&calls, &["bootout", "gui/501/dev.proofkin.worker"]),
        2
    );
}

#[test]
fn install_refuses_a_missing_profile_without_calling_the_scheduler() {
    let (home, scheduler, profile) = setup(Platform::Linux);
    let err = scheduler
        .install(
            &profile,
            &home.path().join("proofkin"),
            Settings {
                args: Vec::new(),
                working_dir: home.path().to_owned(),
                path: None,
            },
        )
        .unwrap_err();
    assert_eq!(err.to_string(), "profile 'worker' does not exist");
    assert!(!home.path().join("calls.jsonl").exists());
    assert!(!profile.dir.exists());
}
