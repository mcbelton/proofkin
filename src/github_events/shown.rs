//! How Settings and `proofkin doctor` show each repository's subscription (#2522): every linked
//! repository, with its subscription as the agent's hub has it, else looking for its host's
//! reason or not started. Doctor runs in a process of its own, so the running agent keeps its
//! hub's subscriptions in its profile ([`keep`]), and doctor reads them only while that same
//! agent runs ([`running`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{RepoStatus, Status, Why, hub, key};
use crate::profile::{InstanceProcess, Profile};
use crate::repo_account::Cli;

/// The file in a profile where its running agent keeps its subscriptions.
pub const FILE: &str = "github-events.json";
/// How often the running agent keeps them, when they changed.
const KEEP_EVERY: Duration = Duration::from_secs(10);
/// What gh says when it has no webhook extension.
const NO_EXTENSION: &str = "unknown command \"webhook\"";

/// What the running agent keeps: its process, and its hub's subscriptions.
#[derive(Serialize, Deserialize)]
struct Kept {
    process: InstanceProcess,
    repos: Vec<KeptRepo>,
}

/// A subscription, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeptRepo {
    repo: String,
    #[serde(flatten)]
    status: Status,
    holders: usize,
    reconnects: u64,
}

impl From<RepoStatus> for KeptRepo {
    fn from(shown: RepoStatus) -> Self {
        Self {
            repo: shown.repo,
            status: shown.status,
            holders: shown.holders,
            reconnects: shown.reconnects,
        }
    }
}

/// Each of the repositories in `linked` (each `host/owner/name`, or `owner/name` on github.com)
/// and each of `statuses`, by repository: as `statuses` has it, else looking, for its host's
/// reason or, on github.com, as not started, with no holder.
pub fn linked(
    linked: impl IntoIterator<Item = String>,
    statuses: &[RepoStatus],
) -> Vec<RepoStatus> {
    let mut shown: BTreeMap<String, RepoStatus> = statuses
        .iter()
        .map(|status| (status.repo.clone(), status.clone()))
        .collect();
    for repo in linked {
        let repo = key(&repo);
        shown.entry(repo.clone()).or_insert_with(|| {
            let host = repo.split('/').next().unwrap_or_default();
            let why = Why::of_host(host).unwrap_or(Why::NotStarted);
            RepoStatus::new(repo, Status::Looking { why, detail: None }, 0, 0)
        });
    }
    shown.into_values().collect()
}

/// Keeps the agent hub's subscriptions in `profile` while the agent runs, each time they
/// change, so `proofkin doctor` can show them.
pub async fn keep(profile: Profile) {
    let Some(process) = InstanceProcess::current() else {
        return;
    };
    let path = profile.dir.join(FILE);
    let mut kept: Option<Vec<KeptRepo>> = None;
    loop {
        let repos: Vec<KeptRepo> = hub().statuses().into_iter().map(Into::into).collect();
        if let Err(error) = keep_changed(&path, process, repos, &mut kept) {
            eprintln!("could not keep the GitHub event subscriptions for doctor: {error:#}");
        }
        tokio::time::sleep(KEEP_EVERY).await;
    }
}

/// Writes `repos` to `path` unless they are what `kept` says was written last; `kept` becomes
/// them only once written, so one that couldn't be written is tried again next time.
fn keep_changed(
    path: &Path,
    process: InstanceProcess,
    repos: Vec<KeptRepo>,
    kept: &mut Option<Vec<KeptRepo>>,
) -> Result<()> {
    if kept.as_ref() == Some(&repos) {
        return Ok(());
    }
    write(path, process, &repos)?;
    *kept = Some(repos);
    Ok(())
}

fn write(path: &Path, process: InstanceProcess, repos: &[KeptRepo]) -> Result<()> {
    let json = serde_json::to_vec(&Kept {
        process,
        repos: repos.to_vec(),
    })?;
    crate::store::write_atomic(path, &json)
}

/// The subscriptions the agent running with `profile` keeps (see [`keep`]); None when no agent
/// runs with it, or it hasn't kept them.
pub fn running(profile: &Profile) -> Option<Vec<RepoStatus>> {
    if !profile.is_running() {
        return None;
    }
    read(&profile.dir.join(FILE), profile.instance_process()?)
}

/// The subscriptions kept at `path`, if `process` kept them: an agent that ran with the profile
/// before kept them for its own process.
fn read(path: &Path, process: InstanceProcess) -> Option<Vec<RepoStatus>> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (kept.process == process).then(|| {
        kept.repos
            .into_iter()
            .map(|kept| RepoStatus::new(kept.repo, kept.status, kept.holders, kept.reconnects))
            .collect()
    })
}

/// Whether `gh` has its webhook extension, which `gh webhook forward` needs; Err says why it
/// can't tell.
pub async fn has_extension(gh: &Cli) -> Result<bool, String> {
    let mut cmd = gh.command(&["webhook", "--help"]);
    let out = match cmd.output().await {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("gh isn't installed, so gh webhook forward can't run".to_owned());
        }
        Err(e) => return Err(format!("gh didn't start: {e}")),
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains(NO_EXTENSION) || String::from_utf8_lossy(&out.stdout).contains(NO_EXTENSION)
    {
        Ok(false)
    } else if out.status.success() {
        Ok(true)
    } else {
        let said = stderr.lines().rev().find(|line| !line.trim().is_empty());
        let said = crate::redact::redact(said.unwrap_or_default().trim()).0;
        Err(format!("gh webhook --help failed ({}): {said}", out.status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Doctor shows the subscriptions the agent running with the profile kept, only when that
    /// agent's process kept them: one an agent that ran before kept are not shown.
    #[test]
    fn doctor_reads_the_subscriptions_only_the_running_agents_process_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let process = InstanceProcess {
            pid: 42,
            started: 1_000,
        };
        let heard = BTreeMap::from([("check_suite".to_owned(), 3)]);
        let repos = [
            RepoStatus::new(
                "github.com/octo/app".to_owned(),
                Status::Listening { since: 900, heard },
                2,
                1,
            ),
            RepoStatus::new(
                "github.com/octo/lib".to_owned(),
                Status::Looking {
                    why: Why::NoExtension,
                    detail: Some("gh ended".to_owned()),
                },
                1,
                0,
            ),
        ];
        let kept: Vec<KeptRepo> = repos.iter().cloned().map(Into::into).collect();
        assert_eq!(read(&path, process), None);
        write(&path, process, &kept).unwrap();
        assert_eq!(read(&path, process).as_deref(), Some(&repos[..]));
        let later = InstanceProcess {
            pid: 42,
            started: 2_000,
        };
        assert_eq!(read(&path, later), None);
    }

    /// Subscriptions that couldn't be kept are kept the next time, though they didn't change.
    #[test]
    fn subscriptions_that_couldnt_be_kept_are_kept_next_time() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("profile");
        std::fs::write(&blocked, b"a file where the profile's folder goes").unwrap();
        let path = blocked.join(FILE);
        let process = InstanceProcess {
            pid: 42,
            started: 1_000,
        };
        let repos = vec![KeptRepo::from(RepoStatus::new(
            "github.com/octo/app".to_owned(),
            Status::Looking {
                why: Why::NotStarted,
                detail: None,
            },
            1,
            0,
        ))];
        let mut kept = None;
        assert!(keep_changed(&path, process, repos.clone(), &mut kept).is_err());
        assert_eq!(kept, None);

        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir(&blocked).unwrap();
        keep_changed(&path, process, repos.clone(), &mut kept).unwrap();
        assert_eq!(kept.as_ref(), Some(&repos));
        assert_eq!(read(&path, process).map(|r| r.len()), Some(1));
    }
}
