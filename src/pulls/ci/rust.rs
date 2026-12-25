//! Match a failed job to the worker's own checks. Only a release number, never a
//! command or flags, comes from CI.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use super::{CiLog, FailedCheck};
use crate::evidence::{CheckOptions, Evidence, run_check_live};
use crate::setup::command_cargo_use;
use crate::shares::Share;
use crate::toolchain::{Selection, Versions, behind, composed, release, version};
use crate::worktree::conflicts_named;

#[derive(Default)]
pub(crate) struct RustChecks {
    pub(crate) note: String,
    pub(crate) left: Vec<String>,
    releases: BTreeMap<String, String>,
}

pub(crate) fn difference(ci: &str, worker: &str) -> Option<String> {
    if !release(ci) || !version(worker) || ci == worker {
        return None;
    }
    let why = if behind(worker, ci) == Some(true) {
        "clippy here can't see CI's new lints"
    } else {
        "clippy here can give different results"
    };
    Some(format!("CI ran rustc {ci}, this worker {worker}: {why}"))
}

pub(crate) fn clippy_job(check: &FailedCheck, log: &CiLog) -> bool {
    check.name.to_ascii_lowercase().contains("clippy")
        || log.text.contains("cargo clippy")
        || log.text.contains("clippy::")
}

/// Whether the folder's check `name` runs Clippy, whatever it is called.
pub(crate) fn runs_clippy(name: &str, command: &str) -> bool {
    name == "clippy" || command.split_whitespace().any(|word| word == "clippy")
}

fn matches_job(name: &str, command: &str, check: &FailedCheck, log: &CiLog) -> bool {
    let job = check.name.rsplit(" / ").next().unwrap_or_default();
    let cargo = command.split_whitespace().any(|word| word == "cargo");
    if runs_clippy(name, command) && clippy_job(check, log) {
        return true;
    }
    cargo && (name == job || name == check.name)
}

/// Don't partially rewrite a wrapper or shell pipeline and call it a CI-version run. A
/// `cargo fmt` that names its toolchain keeps it, as `rustfmt.toml` can need nightly, and a
/// command that runs nothing else is left to CI.
fn selected(command: &str, ci: &str) -> Option<String> {
    if !command.trim_start().starts_with("cargo") {
        return None;
    }
    let mut parts = Vec::new();
    let mut selects = false;
    for part in command.split("&&").map(str::trim) {
        if composed(part) {
            return None;
        }
        if part.starts_with("node --test ") {
            parts.push(part.to_owned());
            continue;
        }
        let (program, args) = part.split_once(char::is_whitespace)?;
        if program != "cargo" {
            return None;
        }
        let mut args = args.trim_start();
        if args.starts_with('+') {
            args = args.split_once(char::is_whitespace)?.1.trim_start();
            if args.split_whitespace().next() == Some("fmt") {
                parts.push(part.to_owned());
                continue;
            }
        }
        selects = true;
        parts.push(format!("cargo +{ci} {args}"));
    }
    selects.then(|| parts.join(" && "))
}

async fn install(dir: &Path, ci: &str, clippy: bool, rustfmt: bool, timeout: Duration) -> bool {
    // A worker's minimal rustup profile includes neither component.
    let mut command = format!("rustup toolchain install {ci}");
    for (needed, component) in [(clippy, "clippy"), (rustfmt, "rustfmt")] {
        if needed {
            command += &format!(" --component {component}");
        }
    }
    let options = CheckOptions {
        program: Some(command.split_whitespace().map(str::to_owned).collect()),
        ..CheckOptions::default()
    };
    run_check_live("install-ci-rust", &command, dir, timeout, &options, |_| {})
        .await
        .passed
}

impl RustChecks {
    pub(crate) async fn prepare(
        failures: &[(FailedCheck, CiLog)],
        checks: &[(&String, Option<&String>)],
        dir: &Path,
        worker: Option<&str>,
        allowed: impl Fn() -> bool,
        timeout: Duration,
        named_tests: impl Fn(&str, &CiLog) -> bool,
    ) -> (Self, BTreeMap<String, String>) {
        let mut choice = Self::default();
        let mut commands = BTreeMap::new();
        let jobs: Vec<_> = failures
            .iter()
            .filter_map(|(check, log)| {
                let ci = log.rustc.as_deref().filter(|v| release(v))?;
                Some((check, log, ci))
            })
            .collect();
        let mut installed = BTreeMap::new();
        let mut notes = Vec::new();
        let mut compared = BTreeSet::new();
        let targeted = |name: &str, command: &str| -> BTreeSet<&str> {
            jobs.iter()
                .filter(|(check, log, _)| {
                    matches_job(name, command, check, log)
                        || (command.starts_with("cargo test ") && named_tests(name, log))
                })
                .map(|&(_, _, ci)| ci)
                .collect()
        };
        for &(name, command) in checks {
            let Some(command) = command else { continue };
            let targets = targeted(name, command);
            let Some(&ci) = targets.first() else { continue };
            // A folder check can already select a different release from the worktree.
            let local = match Selection::of(command) {
                Selection::Default => worker.map(str::to_owned),
                Selection::Named(_) => Versions::probe(dir, command, &[])
                    .await
                    .and_then(|tools| tools.rustc),
                Selection::Unmeasured => None,
            };
            for target in &targets {
                compared.insert(*target);
                if let Some(why) = local.as_deref().and_then(|v| difference(target, v))
                    && !notes.contains(&why)
                {
                    notes.push(why);
                }
            }
            if targets.len() > 1 {
                notes.push(format!("CI used several Rust releases for `{name}`"));
            } else if local.is_none() {
                notes.push(format!(
                    "CI ran rustc {ci}, couldn't verify this worker's rustc for `{name}`"
                ));
            } else if local.as_deref() == Some(ci) {
                continue;
            } else if !allowed() {
                let why = "this worker doesn't allow Rust installs".to_owned();
                if !notes.contains(&why) {
                    notes.push(why);
                }
            } else if let Some(chosen) = selected(command, ci) {
                let ok = match installed.get(ci) {
                    Some(ok) => *ok,
                    None => {
                        // Installed once, with what every check that runs with it needs.
                        let mut clippy = jobs
                            .iter()
                            .any(|(check, log, target)| *target == ci && clippy_job(check, log));
                        let mut rustfmt = false;
                        for &(name, command) in checks {
                            if let Some(command) = command
                                && targeted(name, command).contains(ci)
                            {
                                let uses = command_cargo_use(command);
                                clippy |= uses.clippy;
                                rustfmt |= uses.rustfmt;
                            }
                        }
                        let ok = install(dir, ci, clippy, rustfmt, timeout).await;
                        installed.insert(ci, ok);
                        if !ok {
                            notes.push(format!("couldn't install rustc {ci}"));
                        }
                        ok
                    }
                };
                if ok {
                    choice.releases.insert(name.clone(), ci.to_owned());
                    commands.insert(name.clone(), chosen);
                    continue;
                }
            } else {
                notes.push(format!("can't select CI's Rust for `{name}`"));
            }
            choice.left.push(name.clone());
        }
        for (_, _, ci) in jobs {
            if compared.insert(ci)
                && let Some(why) = worker.and_then(|v| difference(ci, v))
            {
                notes.push(why);
            }
        }
        if !choice.releases.is_empty() {
            let names = choice.releases.keys().cloned().collect::<Vec<_>>();
            notes.push(format!("using CI's Rust for {}", conflicts_named(&names)));
        }
        if !choice.left.is_empty() {
            notes.push(format!("left to CI: {}", conflicts_named(&choice.left)));
        }
        choice.note = notes.join("; ");
        (choice, commands)
    }

    /// A late merge checks the signed work again. Don't bring back a deferred check
    /// or run an overridden one with the default toolchain on that path.
    pub(crate) fn for_merge(
        &self,
        share: &Share,
        signed: &Evidence,
        allowed: impl FnOnce() -> bool,
    ) -> Option<(Share, Evidence)> {
        if self.left.is_empty() && self.releases.is_empty() {
            return None;
        }
        let mut share = share.clone();
        let mut signed = signed.clone();
        let mut left = self.left.clone();
        let allowed = !self.releases.is_empty() && allowed();
        for (name, ci) in &self.releases {
            if allowed
                && let Some(command) = share.checks.get_mut(name)
                && let Some(chosen) = selected(command, ci)
            {
                *command = chosen;
            } else {
                left.push(name.clone());
            }
        }
        signed.checks.retain(|c| !left.contains(&c.name));
        share.pull_request_checks.retain(|n| !left.contains(n));
        Some((share, signed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_rust_replaces_the_toolchain_of_what_compiles_never_a_named_one_of_cargo_fmt() {
        for (command, chosen) in [
            (
                "cargo +nightly fmt --check && cargo clippy -- -D warnings",
                Some("cargo +nightly fmt --check && cargo +1.101.0 clippy -- -D warnings"),
            ),
            (
                "cargo fmt --check && cargo +1.100.1 clippy",
                Some("cargo +1.101.0 fmt --check && cargo +1.101.0 clippy"),
            ),
            ("cargo fmt --check", Some("cargo +1.101.0 fmt --check")),
            ("cargo +nightly fmt --check", None),
        ] {
            assert_eq!(selected(command, "1.101.0").as_deref(), chosen, "{command}");
        }
    }
}
