//! Learn this repository's pull request (#1157): the repository's own skill, as its owner
//! reviewed it, goes to the repository by pull request as `.proofkin/skills/<name>.md` (or
//! over the file the repository keeps it in), on a new `proofkin/skill-…` branch from its
//! default branch as GitHub has it now. A local bare repository stands in for GitHub, and a
//! fake `gh` records the pull requests. This test binary has one test, as it sets
//! `PROOFKIN_GH`.

use std::path::Path;
use std::process::Command;

use proofkin::github::{GithubCredentials, Repo};
use proofkin::repo_skill::open_pull_request;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Commits `text` as `file` in repository `dir`, whatever line-ending settings the machine's
/// git has.
fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(dir, &["-c", "core.safecrlf=false", "add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

fn clone(origin: &Path, to: &Path) {
    let status = Command::new("git")
        .args(["clone", "-q"])
        .arg(origin)
        .arg(to)
        .status()
        .unwrap();
    assert!(status.success());
    git(to, &["config", "core.autocrlf", "false"]);
}

#[tokio::test]
async fn the_repositorys_skill_is_proposed_by_pull_request_from_its_default_branch() {
    let tmp = tempfile::tempdir().unwrap();
    // "GitHub": a bare repository whose main keeps skill app-dev.
    let origin = tmp.path().join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "--initial-branch=main"]);
    let seed = tmp.path().join("seed");
    clone(&origin, &seed);
    git(&seed, &["checkout", "-q", "-b", "main"]);
    let old = "---\nname: app-dev\ndescription: How to change app\n---\nRun `make old`.\n";
    commit(&seed, ".proofkin/skills/app-dev.md", old, "init");
    git(&seed, &["push", "-q", "origin", "main"]);
    let app = tmp.path().join("app");
    clone(&origin, &app);
    // GitHub moves on after the clone: the pull request starts from where it is now.
    commit(&seed, "README.md", "app\n", "readme");
    git(&seed, &["push", "-q", "origin", "main"]);
    let head = git(&seed, &["rev-parse", "HEAD"]);
    let repo = Repo {
        name: "app".into(),
        slug: "acme/app".into(),
        host: "github.com".into(),
        path: app.clone(),
        branch: "main".into(),
    };
    let creds = GithubCredentials {
        user: "alice".into(),
        host: "github.com".into(),
        token: "t0k3n-never-stored".into(),
    };
    let root = tmp.path().join("worktrees");

    // gh opens the pull request, with the profile's token in its environment.
    let fake = tmp.path().join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let record = tmp.path().join("gh-calls.txt");
    let url = "https://github.com/acme/app/pull/9";
    if cfg!(windows) {
        std::fs::write(
            &fake,
            format!(
                "@echo off\r\necho %*>> \"{0}\"\r\necho token=%GH_TOKEN%>> \"{0}\"\r\n\
                 findstr \"^\" >> \"{0}\"\r\necho.>> \"{0}\"\r\necho {url}\r\n",
                record.display()
            ),
        )
        .unwrap();
    } else {
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{0}'\necho \"token=$GH_TOKEN\" >> '{0}'\n\
                 cat >> '{0}'\necho >> '{0}'\necho {url}\n",
                record.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // SAFETY: this test binary has a single test, so nothing reads the environment concurrently.
    unsafe {
        std::env::set_var("PROOFKIN_GH", &fake);
        std::env::set_var("PROOFKIN_TEST_GH_LOCKS", tmp.path().join("gh-locks"));
    }
    let shown = |branch: &str, file: &str| {
        git(&origin, &["show", &format!("{branch}:{file}")]).replace("\r\n", "\n")
    };

    // The skill the repository keeps is updated in its file, as its owner reviewed it.
    let reviewed = "---\nname: app-dev\ndescription: How to change app\n---\n\
                    ## Building and testing\nRun `make test`.";
    let updated = open_pull_request(&creds, &repo, &root, "app-dev", reviewed, None)
        .await
        .unwrap();
    assert_eq!(updated.url, url);
    assert_eq!(updated.file, ".proofkin/skills/app-dev.md");
    assert!(updated.updated);
    assert!(
        updated.branch.starts_with("proofkin/skill-app-dev-"),
        "{}",
        updated.branch
    );
    assert_eq!(shown(&updated.branch, &updated.file), reviewed);
    assert_eq!(
        git(&origin, &["rev-parse", &format!("{}^", updated.branch)]),
        head,
        "it starts from the repository's main as it is now"
    );
    let range = format!("{}^..{}", updated.branch, updated.branch);
    assert_eq!(
        git(&origin, &["diff", "--name-only", &range]),
        ".proofkin/skills/app-dev.md"
    );
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s", &updated.branch]),
        "Update the repository's skill app-dev"
    );
    let calls = std::fs::read_to_string(&record).unwrap();
    let head_arg = format!("--head {}", updated.branch);
    for part in [
        "pr create",
        "--repo github.com/acme/app",
        "--base main",
        head_arg.as_str(),
        "token=t0k3n-never-stored",
        "This updates `.proofkin/skills/app-dev.md`, a skill this repository keeps for Proofkin",
    ] {
        assert!(calls.contains(part), "{part:?} in {calls}");
    }

    // A skill it hasn't yet gets front matter naming it, in a file of its name.
    let added = open_pull_request(
        &creds,
        &repo,
        &root,
        "app-review",
        "Review every change with care.",
        None,
    )
    .await
    .unwrap();
    assert!(!added.updated);
    assert_eq!(added.file, ".proofkin/skills/app-review.md");
    assert!(
        added.branch.starts_with("proofkin/skill-app-review-"),
        "{}",
        added.branch
    );
    let text = shown(&added.branch, &added.file);
    assert!(
        text.starts_with("---\nname: app-review\ndescription: ")
            && text.ends_with("\n---\n\nReview every change with care."),
        "{text}"
    );
    let calls = std::fs::read_to_string(&record).unwrap();
    assert!(
        calls.contains("This adds `.proofkin/skills/app-review.md`"),
        "{calls}"
    );

    // What the repository says already, or a skill naming another, opens nothing.
    let same = open_pull_request(&creds, &repo, &root, "app-dev", old, None)
        .await
        .unwrap_err();
    assert_eq!(
        format!("{same:#}"),
        ".proofkin/skills/app-dev.md on main says that already: there is nothing to propose"
    );
    let other = "---\nname: other\n---\nRun it.";
    let refused = open_pull_request(&creds, &repo, &root, "app-dev", other, None)
        .await
        .unwrap_err();
    assert_eq!(
        format!("{refused:#}"),
        "its front matter names the skill 'other', not 'app-dev'"
    );
    let pushed = git(
        &origin,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/proofkin/",
        ],
    );
    assert_eq!(pushed.lines().count(), 2, "{pushed}");
    assert_eq!(calls.matches("pr create").count(), 2, "{calls}");
    assert_eq!(
        std::fs::read_to_string(&record).unwrap(),
        calls,
        "no other pull request opened"
    );
}
