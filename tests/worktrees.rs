//! `proofkin worktrees` (#1614): what an agent's work keeps on disk beside its worktrees, and
//! its housekeeping run now, or as a dry run.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proofkin::{Access, Profile};

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

/// When the fixture's commits were made: 3 hours before the test.
fn three_hours_ago() -> u64 {
    (SystemTime::now() - 3 * HOUR)
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Runs git in `dir` as a test user, committing 3 hours ago, and gives what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let date = format!("{} +0000", three_hours_ago());
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Writes `bytes` bytes to `path`, last written `ago` ago.
fn write(path: &Path, bytes: usize, ago: Duration) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - ago)
        .unwrap();
}

/// A worker's profile, in a Proofkin home of its own, with what its agent's work left: its
/// folder `app` shared with worktrees, whose task branch `merged` is on its base branch and
/// `unfinished` holds a task's unfinished work, both committed 3 hours ago; an idle worktree
/// whose 3 KiB of build caches no task used for 3 days; and two model session logs,
/// `old-session` (2 KiB, last written 8 days ago) and `new-session` (1 KiB, just now).
struct Worker {
    home: tempfile::TempDir,
    profile: Profile,
    repo: PathBuf,
    base: String,
    merged: String,
    unfinished: String,
}

impl Worker {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
        fs::create_dir_all(&profile.dir).unwrap();
        let repo = home.path().join("app");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let base = git(&repo, &["symbolic-ref", "--short", "HEAD"]);
        let made = three_hours_ago();
        let merged = format!("p2p/boss/1-{made}");
        git(&repo, &["branch", &merged]);
        let unfinished = format!("p2p/boss/2-{made}");
        let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
        let commit = git(
            &repo,
            &[
                "commit-tree",
                &tree,
                "-p",
                "HEAD",
                "-m",
                "Port the API (unfinished)",
            ],
        );
        git(
            &repo,
            &["update-ref", &format!("refs/heads/{unfinished}"), &commit],
        );
        profile
            .update_shares(|shares| {
                shares
                    .add_with("app", &repo, Access::WorkspaceWrite, BTreeMap::new(), true)
                    .map(|_| ())
            })
            .unwrap();
        let peer = profile.worktrees_dir().join("app").join("boss");
        write(
            &peer.join(".cache").join("1").join("target").join("app"),
            3072,
            Duration::ZERO,
        );
        write(&peer.join(".cache").join("1.lock"), 0, 3 * DAY);
        let worker = Self {
            home,
            profile,
            repo,
            base,
            merged,
            unfinished,
        };
        let sessions = worker.sessions();
        write(
            &sessions.join("old-session").join("events.jsonl"),
            2048,
            8 * DAY,
        );
        write(
            &sessions.join("new-session").join("events.jsonl"),
            1024,
            Duration::ZERO,
        );
        worker
    }

    /// Where the model's session logs are.
    fn sessions(&self) -> PathBuf {
        self.profile.dir.join("copilot").join("session-state")
    }

    /// The build caches the idle worktree keeps for its next task.
    fn caches(&self) -> PathBuf {
        let peer = self.profile.worktrees_dir().join("app").join("boss");
        peer.join(".cache").join("1")
    }

    fn has_branch(&self, branch: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// Runs `proofkin worktrees` with `args` for the worker's profile: whether it succeeded,
    /// and what it printed and said on stderr.
    fn worktrees(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .arg("worktrees")
            .args(args)
            .args(["--profile", "worker"])
            .env("PROOFKIN_HOME", self.home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (out.status.success(), said(&out.stdout), said(&out.stderr))
    }
}

/// `proofkin worktrees --clean --dry-run` lists what housekeeping would remove now and why,
/// and the task branches it keeps and why, and removes nothing: the old session log, the
/// merged branch and the idle worktree's build caches all stay, and no pass is recorded.
#[test]
fn proofkin_worktrees_clean_dry_run_lists_what_it_would_remove_and_removes_nothing() {
    let worker = Worker::new();
    let (ok, said, error) = worker.worktrees(&["--clean", "--dry-run"]);
    assert!(ok, "{error}");
    assert_eq!(
        said,
        format!(
            "Housekeeping would remove these, 5 KiB in all (a dry run: nothing is removed):\n\
             \x20 the model session log old-session (2 KiB): last written 8 days ago; session \
             logs are kept 7 days\n\
             \x20 task branch app: {merged}: its commit is on {base}\n\
             \x20 the build caches of idle worktree app/boss/1 (3 KiB): no task used it for 3 \
             days; idle worktrees keep their build caches 48 hours\n\
             It keeps these task branches:\n\
             \x20 app: {unfinished}: it holds unfinished work from 3 hours ago, kept 14 days\n",
            merged = worker.merged,
            base = worker.base,
            unfinished = worker.unfinished,
        )
    );
    let sessions = worker.sessions();
    assert!(sessions.join("old-session").join("events.jsonl").is_file());
    assert!(sessions.join("new-session").join("events.jsonl").is_file());
    assert!(worker.has_branch(&worker.merged), "the merged branch stays");
    assert!(worker.has_branch(&worker.unfinished));
    assert!(
        worker.caches().join("target").join("app").is_file(),
        "the idle worktree keeps its build caches"
    );
    assert!(
        !worker.profile.housekeeping_path().exists(),
        "no pass is recorded"
    );
}

/// `proofkin worktrees` shows the folder's task branches and the model's session logs beside
/// the worktrees, with what they all take; `--clean` runs the housekeeping now, removing what
/// goes and recording the pass, which the listing then shows as the last cleanup.
#[test]
fn proofkin_worktrees_shows_task_branches_and_session_logs_and_clean_runs_the_housekeeping_now() {
    let worker = Worker::new();
    let (ok, said, error) = worker.worktrees(&[]);
    assert!(ok, "{error}");
    let branch = |name: &str, said: &str| format!("  app: {name}  committed 3 hours ago{said}\n");
    let session = |id: &str, size: &str, said: &str| format!("  {id}  {size:>10}  {said}\n");
    let listed = [
        format!("  app/boss/1  idle    {:>10}  used 3 days ago\n", "0.0 GiB"),
        "1 worktree, 0.0 GiB with their build caches\n".to_owned(),
        branch(
            &worker.merged,
            &format!(
                "; the next cleanup removes it: its commit is on {}",
                worker.base
            ),
        ),
        branch(
            &worker.unfinished,
            "; stays: it holds unfinished work from 3 hours ago, kept 14 days",
        ),
        "2 task branches\n".to_owned(),
        session("old-session", "2 KiB", "last written 8 days ago"),
        session("new-session", "1 KiB", "last written just now"),
        format!(
            "2 model session logs, 3 KiB, in {}\n",
            worker.sessions().display()
        ),
        "Footprint: 6 KiB in all: worktrees 0 B, build caches 3 KiB, model session logs 3 KiB; \
         1 worktree, 2 task branches, 2 model session logs\n"
            .to_owned(),
        "No cleanup yet: the agent cleans up hourly and when a task ends\n".to_owned(),
        "Housekeeping: session logs kept 7 days; ended tasks' branches 14 days; idle worktrees' \
         build caches 48 hours; build caches capped at 40 GiB a worktree\n"
            .to_owned(),
    ];
    assert_eq!(said, listed.concat());

    let (ok, said, error) = worker.worktrees(&["--clean"]);
    assert!(ok, "{error}");
    let removed = "removed 1 model session log, 1 task branch and 1 idle worktree's build caches \
                   (5 KiB freed)";
    assert_eq!(said, format!("Housekeeping {removed}\n"));
    assert!(!worker.sessions().join("old-session").exists());
    assert!(worker.sessions().join("new-session").exists());
    assert!(!worker.has_branch(&worker.merged));
    assert!(worker.has_branch(&worker.unfinished));
    assert!(!worker.caches().exists());

    let (ok, said, error) = worker.worktrees(&[]);
    assert!(ok, "{error}");
    assert!(
        said.contains(&format!("\nLast cleanup just now: {removed}\n")),
        "{said}"
    );
}
