//! Rust versions observed by folder checks and in failed CI jobs (#3935).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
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

impl Versions {
    pub(crate) fn selector(command: &str) -> Option<&str> {
        let mut words = command.split_whitespace();
        match words.next() {
            Some("cargo" | "rustc") => words.next().filter(|s| s.starts_with('+')),
            _ => None,
        }
    }

    pub fn parse(rustc: &str, clippy: &str) -> Self {
        Self {
            rustc: output_version(rustc, "rustc"),
            clippy: output_version(clippy, "clippy"),
        }
    }

    /// Probe in the check's directory, including a `cargo +VERSION` override. Neither
    /// a missing component nor a missing toolchain is permission to install it.
    pub(crate) async fn probe(dir: &Path, command: &str, env: &[(String, String)]) -> Option<Self> {
        if !dir.join("Cargo.toml").is_file() && !dir.join("rust-toolchain.toml").is_file() {
            return None;
        }
        let selector = Self::selector(command);
        let run = |program: &str, args: &[&str]| {
            let mut cmd = Command::new(program);
            crate::evidence::check_environment(&mut cmd);
            cmd.current_dir(dir)
                .args(selector)
                .args(args)
                .envs(env.iter().map(|(k, v)| (k, v)))
                .env("RUSTUP_AUTO_INSTALL", "0")
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            async move {
                let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
                    .await
                    .ok()?
                    .ok()?;
                out.status
                    .success()
                    .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
            }
        };
        let (rustc, clippy) = tokio::join!(run("rustc", &["-V"]), run("cargo", &["clippy", "-V"]));
        Some(Self::parse(
            rustc.as_deref().unwrap_or_default(),
            clippy.as_deref().unwrap_or_default(),
        ))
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
