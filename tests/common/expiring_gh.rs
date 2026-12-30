//! A gh whose sign-ins expire and renew on a clock the test sets (issue #4634): the script
//! `tests/fixtures/expiring_gh.cjs`, which says what it does, set up in a folder of the test's.
//!
//! ```ignore
//! let gh = ExpiringGh::new(dir.path());
//! gh.sign_in("github.com", "octo", Some(3600)); // or None: a sign-in that never expires
//! let (program, prefix) = gh.command();
//! let cli = GhCli::with_program(program, prefix).with_locks(gh.locks());
//! gh.pass(3600); // its token has expired: asking gh renews it
//! assert_eq!(gh.report().overlaps, 0);
//! ```
//!
//! A process of its own takes it as `PROOFKIN_GH` instead: `command.envs(gh.env())`.
//!
//! Include it with `#[path = "common/expiring_gh.rs"]`; unit tests use
//! `crate::gh_auth::expiring_gh`.
#![allow(dead_code)] // Each crate that includes it uses a part of it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use serde_json::{Value, json};

/// The clock a new fake starts at: 2027-01-15 08:00:00 UTC.
pub const START: u64 = 1_800_000_000;

pub struct ExpiringGh {
    dir: PathBuf,
}

/// What the fake counted.
#[derive(Debug, Deserialize)]
pub struct Report {
    /// `gh auth token` and `gh auth status` calls.
    pub asked: usize,
    pub refreshes: usize,
    /// Refreshes that started while another of the same account ran.
    pub overlaps: usize,
    pub no_refresh: usize,
    /// Refreshes that run now.
    pub running: usize,
    /// Refreshes that were ended before they were done.
    pub killed: usize,
    /// Whose token GitHub answered each API call for: the account, and how many tokens it had
    /// got by then, as in `octo 2`.
    pub called: Vec<String>,
    /// The same for each push.
    pub pushed: Vec<String>,
}

impl ExpiringGh {
    /// A fake gh 2.108 in `dir`, with nobody signed in: new sign-ins expire, a renewal is
    /// quick and gives a token for an hour, and GitHub says when a token expires.
    pub fn new(dir: &Path) -> Self {
        let dir = dir.join("expiring-gh");
        for folder in ["accounts", "server", "refreshing", "home", "tmp", "bin"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        fs::write(dir.join("events.jsonl"), "").unwrap();
        let gh = Self { dir };
        gh.write(
            "settings.json",
            &json!({
                "now": START,
                "near_s": 60,
                "lifetime_s": 3600,
                "slow_ms": 0,
                "expiring_credentials": "enabled",
                "sends_expiry": true,
                "push_fails_after_s": 0,
            }),
        );
        // Once, before anything runs them: Linux refuses to write a program while it runs, and
        // one being written can't be run (#4670).
        gh.write_launcher("gh", "");
        gh.write_launcher("git", "fake git ");
        gh
    }

    /// The fake another process set up in `dir`.
    pub fn open(dir: &Path) -> Self {
        Self {
            dir: dir.join("expiring-gh"),
        }
    }

    /// Changes one setting (see the script): `slow_ms`, `expiring_credentials`,
    /// `sends_expiry` or `push_fails_after_s`.
    pub fn set(&self, setting: &str, value: Value) {
        let mut settings = self.read("settings.json");
        assert!(settings.get(setting).is_some(), "no setting {setting}");
        settings[setting] = value;
        self.write("settings.json", &settings);
    }

    /// Moves the clock `seconds` on.
    pub fn pass(&self, seconds: u64) {
        let now = self.read("settings.json")["now"].as_u64().unwrap();
        self.set("now", json!(now + seconds));
    }

    /// Signs `login` in to `host`, again where it is already, with a token that lasts
    /// `lifetime` seconds (None: for good). The first account of a host is its active one.
    pub fn sign_in(&self, host: &str, login: &str, lifetime: Option<u64>) {
        let name = format!("{host}__{login}").to_lowercase();
        let server = self.dir.join("server").join(&name);
        let before: u64 = fs::read_to_string(&server).map_or(0, |n| n.parse().unwrap());
        let generation = before + 1;
        let account = format!("accounts/{name}.json");
        let first = !fs::read_dir(self.dir.join("accounts")).unwrap().any(|a| {
            let other = a.unwrap().file_name().into_string().unwrap();
            other.starts_with(&format!("{host}__"))
        });
        let active = first || (before > 0 && self.read(&account)["active"] == true);
        let now = self.read("settings.json")["now"].as_u64().unwrap();
        let word: String = login.chars().filter(char::is_ascii_alphanumeric).collect();
        fs::write(server, generation.to_string()).unwrap();
        self.write(
            &account,
            &json!({
                "host": host,
                "login": login,
                "active": active,
                "token": format!("gho_{word}{generation:032}"),
                "expires_at": lifetime.map(|seconds| now + seconds),
                "generation": generation,
                "refused": false,
            }),
        );
    }

    /// Has GitHub refuse to renew `login`'s sign-in until it signs in again.
    pub fn refuse(&self, host: &str, login: &str) {
        let name = format!("accounts/{host}__{login}.json").to_lowercase();
        let mut account = self.read(&name);
        account["refused"] = json!(true);
        self.write(&name, &account);
    }

    /// The token gh keeps for `login` now, without asking gh.
    pub fn kept_token(&self, host: &str, login: &str) -> String {
        let account = self.read(&format!("accounts/{host}__{login}.json").to_lowercase());
        account["token"].as_str().unwrap().to_owned()
    }

    /// The program and the arguments before gh's own.
    pub fn command(&self) -> (PathBuf, Vec<String>) {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/expiring_gh.cjs");
        let prefix = [&script, &self.dir].map(|path| path.display().to_string());
        ("node".into(), prefix.into())
    }

    /// A folder for the locks of this gh's sign-ins.
    pub fn locks(&self) -> PathBuf {
        self.dir.join("locks")
    }

    /// The variables a process runs with to use this gh, and only temporary folders for its
    /// home, Proofkin's and gh's.
    pub fn env(&self) -> Vec<(&'static str, PathBuf)> {
        let home = self.dir.join("home");
        let tmp = self.dir.join("tmp");
        vec![
            ("PROOFKIN_GH", self.launcher("gh")),
            ("PROOFKIN_HOME", home.join(".proofkin")),
            ("GH_CONFIG_DIR", home.join("gh")),
            ("HOME", home.clone()),
            ("USERPROFILE", home),
            ("TMPDIR", tmp.clone()),
            ("TMP", tmp.clone()),
            ("TEMP", tmp),
        ]
    }

    /// A git, for `PROOFKIN_GIT`, whose pushes GitHub takes with this gh's tokens alone.
    pub fn git(&self) -> PathBuf {
        self.launcher("git")
    }

    /// The program `name` that [`Self::new`] wrote.
    fn launcher(&self, name: &str) -> PathBuf {
        let file = if cfg!(windows) {
            format!("{name}.cmd")
        } else {
            name.to_owned()
        };
        self.dir.join("bin").join(file)
    }

    /// Writes the program `name`, which runs the script with `first` before its own arguments.
    fn write_launcher(&self, name: &str, first: &str) {
        let (program, prefix) = self.command();
        let [script, dir] = prefix.try_into().unwrap();
        let program = program.display();
        let run = if cfg!(windows) {
            format!("@{program} \"{script}\" \"{dir}\" {first}%*\r\n")
        } else {
            format!("#!/bin/sh\nexec {program} '{script}' '{dir}' {first}\"$@\"\n")
        };
        let launcher = self.launcher(name);
        fs::write(&launcher, run).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    pub fn report(&self) -> Report {
        let (program, prefix) = self.command();
        let out = Command::new(program)
            .args(prefix)
            .args(["fake", "report"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn read(&self, file: &str) -> Value {
        serde_json::from_slice(&fs::read(self.dir.join(file)).unwrap()).unwrap()
    }

    fn write(&self, file: &str, value: &Value) {
        let (path, temp) = (self.dir.join(file), self.dir.join("writing.tmp"));
        fs::write(&temp, value.to_string()).unwrap();
        fs::rename(temp, path).unwrap();
    }
}
