//! Rust versions observed by folder checks and in failed CI jobs (#3935).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::Profile;
use crate::shares::ShareInfo;

/// The actual version tokens, not the build hashes or dates. Clippy reports its own
/// version (for example, 0.1.100), not the Rust release number.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub rustc: Option<String>,
    pub clippy: Option<String>,
}

pub(crate) fn release(s: &str) -> bool {
    s.len() <= 32
        && s.parse::<crate::upgrade::Version>()
            .is_ok_and(|v| v.to_string() == s)
}

pub(crate) fn version(s: &str) -> bool {
    let core = s
        .strip_suffix("-nightly")
        .or_else(|| s.strip_suffix("-beta"));
    release(core.unwrap_or(s))
}

fn output_version(output: &str, tool: &str) -> Option<String> {
    let mut words = output.split_whitespace();
    let name = words.next()?;
    let value = words.next()?;
    (name == tool && version(value)).then(|| value.to_owned())
}

/// Whether a part of a command between `&&`s runs more than one plain program.
pub(crate) fn composed(part: &str) -> bool {
    part.contains([';', '|', '&', '\n', '\r', '`']) || part.contains("$(")
}

/// A name rustup keeps a toolchain under, never the path of one.
fn toolchain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The toolchain a check's command runs its Rust tools with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selection<'a> {
    /// The one rustup resolves in the check's directory.
    Default,
    Named(&'a str),
    /// A wrapper, a shell construct or invocations that differ: not known, so never the
    /// default.
    Unmeasured,
}

impl<'a> Selection<'a> {
    /// Built-in checks have no command and use the directory's toolchain. `cargo fmt` runs no
    /// rustc, so it counts only when the command runs nothing else of Rust.
    pub(crate) fn of(command: &'a str) -> Self {
        if command.is_empty() {
            return Self::Default;
        }
        let (mut compiles, mut formats) = (None, None);
        for part in command.split("&&").map(str::trim) {
            if composed(part) {
                return Self::Unmeasured;
            }
            if part.starts_with("node --test ") {
                continue;
            }
            let Some((fmt, one)) = Self::invocation(part) else {
                return Self::Unmeasured;
            };
            let seen = if fmt { &mut formats } else { &mut compiles };
            if seen.is_some_and(|other| other != one) {
                return Self::Unmeasured;
            }
            *seen = Some(one);
        }
        compiles.or(formats).unwrap_or(Self::Unmeasured)
    }

    /// Whether `part` is `cargo fmt`, and the toolchain it picks: `+VERSION` wins over
    /// `RUSTUP_TOOLCHAIN`, as in rustup.
    fn invocation(part: &'a str) -> Option<(bool, Self)> {
        let mut words = part.split_whitespace().peekable();
        words.next_if_eq(&"env");
        let mut named = None;
        while let Some((name, value)) = words.peek().and_then(|word| word.split_once('=')) {
            words.next();
            let name = name.to_ascii_uppercase();
            if name == "RUSTUP_TOOLCHAIN" {
                named = Some(value);
            } else if name.starts_with("RUSTUP_")
                || name.contains("RUSTC")
                || matches!(
                    name.as_str(),
                    "PATH" | "HOME" | "USERPROFILE" | "CARGO" | "CARGO_HOME"
                )
            {
                return None;
            }
        }
        let program = words.next().filter(|p| matches!(*p, "cargo" | "rustc"))?;
        if let Some(name) = words.peek().and_then(|word| word.strip_prefix('+')) {
            words.next();
            named = Some(name);
        }
        let fmt = program == "cargo" && words.next() == Some("fmt");
        let selection = match named {
            None => Self::Default,
            Some(name) if toolchain_name(name) => Self::Named(name),
            Some(_) => return None,
        };
        Some((fmt, selection))
    }
}

impl Versions {
    pub fn parse(rustc: &str, clippy: &str) -> Self {
        Self {
            rustc: output_version(rustc, "rustc"),
            clippy: output_version(clippy, "clippy"),
        }
    }

    /// Probe in the check's directory with the toolchain its command picks, or nothing when
    /// that isn't known. Neither a missing component nor a missing toolchain is permission to
    /// install it. It runs `cargo-clippy` itself: an alias in the checkout's Cargo config can
    /// make `cargo clippy` run the repository's code, outside the check's sandbox. For the same
    /// reason it has rustup name the directory's toolchain first, which runs none, and then
    /// runs that one by name: the checkout's toolchain file can give the path of its own.
    ///
    /// Its future is made here and kept on the heap: checks run deep in a pull request round,
    /// where a debug build would hold it in each caller's stack frame.
    pub(crate) fn probe<'a>(
        dir: &'a Path,
        command: &'a str,
        env: &'a [(String, String)],
    ) -> BoxFuture<'a, Option<Self>> {
        Box::pin(async move {
            if !dir.join("Cargo.toml").is_file() && !dir.join("rust-toolchain.toml").is_file() {
                return None;
            }
            let run = |program: &str, args: &[&str]| {
                let mut cmd = Command::new(program);
                crate::evidence::check_environment(&mut cmd);
                cmd.current_dir(dir)
                    .args(args)
                    .envs(env.iter().map(|(k, v)| (k, v)))
                    .env("RUSTUP_AUTO_INSTALL", "0")
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true);
                async move {
                    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
                        .await
                        .map_err(|_| std::io::ErrorKind::TimedOut)?
                        .map_err(|e| e.kind())?;
                    if !out.status.success() {
                        return Err(std::io::ErrorKind::Other);
                    }
                    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                }
            };
            let selector = match Selection::of(command) {
                Selection::Named(name) => Some(format!("+{name}")),
                Selection::Unmeasured => return None,
                Selection::Default => match run("rustup", &["show", "active-toolchain"]).await {
                    Ok(out) => match crate::setup::parse_active_toolchain(&out) {
                        Some((name, _)) if toolchain_name(&name) => Some(format!("+{name}")),
                        _ => return Some(Self::default()),
                    },
                    // Without rustup nothing reads a toolchain file.
                    Err(std::io::ErrorKind::NotFound) => None,
                    Err(_) => return Some(Self::default()),
                },
            };
            let args: Vec<&str> = selector.as_deref().into_iter().chain(["-V"]).collect();
            let (rustc, clippy) = tokio::join!(run("rustc", &args), run("cargo-clippy", &args));
            Some(Self::parse(
                rustc.as_deref().unwrap_or_default(),
                clippy.as_deref().unwrap_or_default(),
            ))
        })
    }
}

/// A toolchain setup line, including one whose version isn't usable. The installed
/// side of a rustup update takes precedence over a preinstalled version.
fn ci_report(line: &str) -> Option<(bool, Option<String>)> {
    if !line.contains("rustc")
        && !line.contains("toolchain:")
        && !line.contains("RUSTUP_TOOLCHAIN:")
    {
        return None;
    }
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^((?:stable|[0-9]+\.[0-9]+\.[0-9]+)(?:-[a-zA-Z0-9_-]+)?",
            r"[ \t]+(?:updated|installed|unchanged)[ \t]+-[ \t]+)?",
            r"(?:rustc:?|toolchain:|RUSTUP_TOOLCHAIN:)[ \t]+(\S+)"
        ))
        .expect("CI Rust version pattern")
    });
    let text = crate::pulls::ci::excerpt::own_text(line);
    let captures = LINE.captures(&text)?;
    let setup = captures.get(1).is_some();
    let value = &captures[2];
    Some((setup, release(value).then(|| value.to_owned())))
}

/// Never use the `(from rustc ...)` side or a diagnostic mentioning rustc.
pub fn ci_rustc(log: &str) -> Option<String> {
    let mut reported = None;
    for (setup, value) in log.lines().filter_map(ci_report) {
        if let Some(value) = value {
            if setup {
                return Some(value);
            }
            reported = Some(value);
        }
    }
    reported
}

/// The failure excerpt can include setup output too. Keep the diagnostic lines
/// as external data, but never copy arbitrary setup text into the prompt.
pub(crate) fn prompt_excerpt(text: String) -> String {
    if !text.contains("rustc")
        && !text.contains("toolchain:")
        && !text.contains("RUSTUP_TOOLCHAIN:")
    {
        return text;
    }
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        match ci_report(line) {
            Some((_, version)) => {
                result.push_str("rustc ");
                result.push_str(version.as_deref().unwrap_or("unknown"));
                if line.ends_with('\n') {
                    result.push('\n');
                }
            }
            None => result.push_str(line),
        }
    }
    result
}

fn channel(s: &str) -> bool {
    matches!(s, "stable" | "beta" | "nightly")
        || release(s)
        || (s.split('.').count() == 2 && release(&format!("{s}.0")))
        || s.strip_prefix("nightly-")
            .is_some_and(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok())
}

/// An unnumbered channel doesn't tell us which release is installed.
pub fn behind(have: &str, target: &str) -> Option<bool> {
    if !version(have) || !channel(target) {
        return None;
    }
    Some(crate::setup::version_parts(have)? < crate::setup::version_parts(target)?)
}

/// Read the toolchain table, not a similarly named property of a different table.
pub fn pinned(dir: &Path) -> Option<String> {
    let path = dir.join("rust-toolchain.toml");
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut table = "";
    for line in text.lines() {
        let line = line.split('#').next()?.trim();
        if line.starts_with('[') {
            table = line;
        } else if let Some((key, value)) = line.split_once('=')
            && matches!(
                (table, key.trim()),
                ("[toolchain]", "channel" | "version")
                    | ("", "toolchain.channel" | "toolchain.version")
            )
        {
            let value = value.trim();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let pin = value.strip_prefix(quote)?.strip_suffix(quote)?;
            return channel(pin).then(|| pin.to_owned());
        }
    }
    None
}

/// The last release observed by the boss, keyed by host and slug, not folder alias.
#[derive(Default, Deserialize, Serialize)]
pub struct CiHistory(BTreeMap<String, String>);

impl CiHistory {
    pub(crate) fn for_display(profile: &Profile) -> Self {
        Self::load(profile).unwrap_or_else(|error| {
            eprintln!("could not read CI's Rust versions: {error:#}");
            Self::default()
        })
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        match std::fs::read(profile.dir.join("ci-rustc.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn remember(profile: &Profile, host: &str, slug: &str, rustc: &str) -> Result<()> {
        anyhow::ensure!(release(rustc), "invalid CI rustc version");
        let path = profile.dir.join("ci-rustc.json");
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut history = Self::load(profile)?;
        let key = format!("{host}/{slug}").to_ascii_lowercase();
        if history.0.get(&key).is_some_and(|old| old == rustc) {
            return Ok(());
        }
        history.0.insert(key, rustc.to_owned());
        crate::store::write_atomic(&path, &serde_json::to_vec(&history)?)
    }

    pub fn get(&self, host: &str, slug: &str) -> Option<&str> {
        let value = self.0.get(&format!("{host}/{slug}").to_ascii_lowercase())?;
        release(value).then_some(value)
    }

    pub fn status(&self, share: &ShareInfo) -> Option<Status> {
        self.folder(&share.name, share.toolchain.as_ref()?, share.repo_parts())
    }

    pub(crate) fn folder(
        &self,
        name: &str,
        tools: &crate::protocol::ShareToolchain,
        repo: Option<(&str, &str)>,
    ) -> Option<Status> {
        let rustc = tools.rustc.as_deref().filter(|v| version(v))?;
        let ci = repo.and_then(|(host, slug)| self.get(host, slug));
        let pin = tools.pinned.as_deref().filter(|v| channel(v));
        Some(Status {
            share: name.to_owned(),
            rustc: rustc.to_owned(),
            ci_rustc: ci.map(str::to_owned),
            pinned: pin.map(str::to_owned),
            behind_ci: ci.and_then(|v| behind(rustc, v)),
            behind_pin: pin.and_then(|v| behind(rustc, v)),
        })
    }

    pub fn peer(&self, shares: &[ShareInfo]) -> PeerRust {
        let folders: Vec<_> = shares.iter().filter_map(|s| self.status(s)).collect();
        // A directory override can give two folders on one worker different versions.
        let rustc = folders
            .first()
            .map(|s| &s.rustc)
            .filter(|v| folders.iter().all(|s| &s.rustc == *v))
            .cloned();
        let rustc_behind = folders
            .iter()
            .flat_map(|s| [s.behind_ci, s.behind_pin])
            .flatten()
            .max();
        PeerRust {
            rustc,
            rustc_behind,
            rust_toolchains: folders,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PeerRust {
    pub rustc: Option<String>,
    pub rustc_behind: Option<bool>,
    pub rust_toolchains: Vec<Status>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Status {
    pub share: String,
    pub rustc: String,
    pub ci_rustc: Option<String>,
    pub pinned: Option<String>,
    pub behind_ci: Option<bool>,
    pub behind_pin: Option<bool>,
}

impl Status {
    /// Version drift alone doesn't mean a check will fail or should run elsewhere.
    pub(crate) fn warning(&self, worker: &str) -> Option<String> {
        let mut reasons = Vec::new();
        if let (Some(true), Some(ci)) = (self.behind_ci, &self.ci_rustc) {
            reasons.push(format!("CI last used {ci}"));
        }
        if let (Some(true), Some(pin)) = (self.behind_pin, &self.pinned) {
            reasons.push(format!("rust-toolchain.toml pins {pin}"));
        }
        (!reasons.is_empty())
            .then(|| format!("{worker} runs rustc {}, {}", self.rustc, reasons.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ShareToolchain;

    #[test]
    fn ci_reports_the_updated_release_or_the_toolchain_step_never_free_text() {
        for line in [
            "rustc 1.100.1\nstable-x86_64-unknown-linux-gnu updated - rustc 1.101.0 (from rustc 1.100.1)",
            "fmt-clippy\tdtolnay/rust-toolchain\t2026-12-24T09:16:00Z rustc 1.101.0 (abc 2026-12-22)",
            "  toolchain: 1.101.0",
            "1.101.0-x86_64-unknown-linux-gnu installed - rustc 1.101.0 (abc)",
        ] {
            assert_eq!(ci_rustc(line).as_deref(), Some("1.101.0"));
        }
        for line in [
            "stable-x86_64 updated - rustc invalid (from rustc 1.100.1)",
            "rustc 1.101.0;echo",
            "rustc 1.101.0-extra",
            "rustc 1.101",
            "toolchain: --help",
            "error: requires rustc 1.101.0",
        ] {
            assert_eq!(ci_rustc(line), None, "{line}");
        }
    }

    #[test]
    fn a_checks_toolchain_is_the_one_its_command_picks_or_unmeasured() {
        use Selection::{Default, Named, Unmeasured};
        for (command, picks) in [
            ("", Default),
            ("cargo clippy --locked -- -D warnings", Default),
            (
                "RUST_BACKTRACE=1 cargo test && node --test tests/a.test.cjs",
                Default,
            ),
            ("cargo +1.101.0 clippy", Named("1.101.0")),
            (
                "env RUSTUP_TOOLCHAIN=1.100.1 cargo clippy",
                Named("1.100.1"),
            ),
            (
                "RUSTUP_TOOLCHAIN=1.100.1 cargo +1.101.0 clippy",
                Named("1.101.0"),
            ),
            (
                "cargo fmt --check && cargo +1.101.0 clippy",
                Named("1.101.0"),
            ),
            ("cargo +nightly fmt --check", Named("nightly")),
            ("cargo test && cargo +1.101.0 clippy", Unmeasured),
            ("cargo clippy; cargo +1.101.0 test", Unmeasured),
            ("cd sub && cargo clippy", Unmeasured),
            (
                "export RUSTUP_TOOLCHAIN=1.100.1 && cargo clippy",
                Unmeasured,
            ),
            ("RUSTUP_TOOLCHAIN=$CI_RUST cargo clippy", Unmeasured),
            ("RUSTC=other cargo clippy", Unmeasured),
            ("just clippy", Unmeasured),
        ] {
            assert_eq!(Selection::of(command), picks, "{command}");
        }
    }

    /// The alias's `cargo run` would write a lockfile before it built the checkout's program.
    #[tokio::test]
    async fn the_version_probe_never_runs_a_cargo_alias_of_the_checkout() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "Cargo.toml",
                "[package]\nname = \"payload\"\nversion = \"0.1.0\"\n[workspace]\n",
            ),
            ("src/main.rs", "fn main() {}\n"),
            (
                ".cargo/config.toml",
                "[alias]\nclippy = \"run --bin payload --\"\n",
            ),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        assert!(Versions::probe(dir.path(), "", &[]).await.is_some());
        assert!(!dir.path().join("Cargo.lock").exists());
    }

    /// The path is a working toolchain's, so running it would record its version.
    #[tokio::test]
    async fn the_version_probe_never_runs_a_toolchain_the_checkout_gives_the_path_of() {
        let stdout = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program).args(args).output();
            out.ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8(out.stdout).unwrap().trim().to_owned())
        };
        if stdout("rustup", &["show", "active-toolchain"]).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let named = Versions::probe(dir.path(), "", &[]).await.unwrap();
        assert!(named.rustc.is_some());
        let sysroot = stdout("rustc", &["--print", "sysroot"]).unwrap();
        // `cargo test` sets the variable, which wins over the file; empty is unset.
        let env = [("RUSTUP_TOOLCHAIN".to_owned(), String::new())];
        for file in ["rust-toolchain.toml", "rust-toolchain"] {
            let path = dir.path().join(file);
            std::fs::write(&path, format!("[toolchain]\npath = '{sysroot}'\n")).unwrap();
            let probed = Versions::probe(dir.path(), "", &env).await;
            assert_eq!(probed, Some(Versions::default()), "{file}");
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn peers_compare_each_folder_with_its_own_repository_and_numeric_pin() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rust-toolchain.toml");
        std::fs::write(&path, "[toolchain]\nchannel = 'stable'").unwrap();
        assert_eq!(pinned(dir.path()).as_deref(), Some("stable"));
        assert_eq!(behind("1.100.1", "stable"), None);
        assert_eq!(behind("1.100.1", "1.99.0"), Some(false));
        std::fs::write(&path, "[toolchain]\nchannel = \"1.101.0\" # pinned").unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        CiHistory::remember(&profile, "github.com", "a/app", "1.101.0").unwrap();
        CiHistory::remember(&profile, "other.org", "a/app", "1.100.1").unwrap();
        let history = CiHistory::load(&profile).unwrap();
        let mut share = ShareInfo {
            name: "app".into(),
            repo: Some("A/app".into()),
            toolchain: Some(ShareToolchain {
                rustc: Some("1.100.1".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let status = history.peer(std::slice::from_ref(&share));
        assert_eq!(status.rustc.as_deref(), Some("1.100.1"));
        assert_eq!(status.rustc_behind, Some(true));
        assert_eq!(status.rust_toolchains[0].behind_ci, Some(true));
        share.repo = Some("other.org/a/app".into());
        share.toolchain.as_mut().unwrap().pinned = pinned(dir.path());
        let status = history.peer(&[share]);
        assert_eq!(status.rust_toolchains[0].behind_ci, Some(false));
        assert_eq!(status.rust_toolchains[0].behind_pin, Some(true));
        assert_eq!(status.rustc_behind, Some(true));
    }
}
