//! scripts/ci_version_bump.py (#4838), which tells CI whether a pull request is only this
//! package's version bump, run on small git repositories in a temporary folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Every version is 0.1.0, so only its place tells the package's own from another.
const MANIFEST: &str = r#"[package]
name = "app"
version = "0.1.0"
edition = "2024"
description = """
version = "0.1.0"
"""

# The other crate.
[dependencies.other]
version = "0.1.0"
"#;

const LOCK: &str = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "app 0.1.0 (registry+https://example.com/index)",
 "helper",
 "other",
]

[[package]]
name = "app"
version = "0.1.0"
source = "registry+https://example.com/index"

[[package]]
name = "helper"
version = "0.1.0"

[[package]]
name = "other"
version = "0.1.0"
source = "registry+https://example.com/index"
"#;

const OLD: &str = "version = \"0.1.0\"";
const NEW: &str = "version = \"0.2.0\"";

/// `text` with its `n`th version line (from 0) set to 0.2.0.
fn bumped(text: &str, n: usize) -> String {
    let (at, _) = text.match_indices(OLD).nth(n).unwrap();
    format!("{}{NEW}{}", &text[..at], &text[at + OLD.len()..])
}

/// The path of a Python with tomllib (3.11), which the script needs. CI must have one. Not the
/// name that found it: `py` would follow the script's first line to another Python.
fn python() -> Option<String> {
    let found = ["python3", "python", "py"].into_iter().find_map(|name| {
        let out = Command::new(name)
            .args(["-c", "import sys, tomllib; print(sys.executable)"])
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
    });
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI has no Python 3.11");
        eprintln!("skipping: no Python 3.11 on PATH to run scripts/ci_version_bump.py");
    }
    found
}

struct Repo {
    python: String,
    dir: tempfile::TempDir,
    /// The first commit, with [`MANIFEST`], [`LOCK`] and src/lib.rs.
    start: String,
}

impl Repo {
    /// None (and a note) when there is no Python.
    fn new() -> Option<Self> {
        let python = python()?;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("gitconfig"), "").unwrap();
        std::fs::create_dir(dir.path().join("repo")).unwrap();
        let mut repo = Self {
            python,
            dir,
            start: String::new(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.write("Cargo.toml", MANIFEST);
        repo.write("Cargo.lock", LOCK);
        repo.write("src/lib.rs", "one\n");
        repo.start = repo.commit();
        Some(repo)
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.path().join("repo").join(file)
    }

    fn run(&self, program: &str, args: &[&str], folder: &Path) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(folder)
            .env("GIT_CONFIG_GLOBAL", self.dir.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", self.dir.path())
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let settings = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.autocrlf=false",
            "-c",
            "gc.auto=0",
        ];
        let done = self.run("git", &[&settings[..], args].concat(), &self.path(""));
        let error = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {error}");
        String::from_utf8(done.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.path(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn bump(&self) {
        self.write("Cargo.toml", &bumped(MANIFEST, 0));
        self.write("Cargo.lock", &bumped(LOCK, 0));
    }

    fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "c"]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// The commit of `change` on top of `base`.
    fn changed(&self, base: &str, change: impl FnOnce(&Self)) -> String {
        self.git(&["checkout", "-qfB", "pull", base]);
        change(self);
        self.commit()
    }

    /// The script's answer and reason for `args`, run in `folder`. It always exits 0 and prints
    /// one line.
    fn answer_in(&self, folder: &Path, args: &[&str]) -> (bool, String) {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/ci_version_bump.py");
        let args = [&[script.to_str().unwrap()][..], args].concat();
        let done = self.run(&self.python, &args, folder);
        let reason = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(done.status.success(), "{args:?}: {reason}");
        let answer = match done.stdout.as_slice() {
            b"version_bump=true\n" => true,
            b"version_bump=false\n" => false,
            other => panic!("{args:?}: {:?}", String::from_utf8_lossy(other)),
        };
        (answer, reason)
    }

    fn answer(&self, args: &[&str]) -> (bool, String) {
        self.answer_in(&self.path(""), args)
    }

    #[track_caller]
    fn assert_bump(&self, base: &str, head: &str) {
        let (answer, reason) = self.answer(&["--base", base, "--head", head]);
        assert!(answer, "{reason}");
    }

    /// The answer is false, for a reason that has `why`.
    #[track_caller]
    fn assert_not(&self, what: &str, base: &str, head: &str, why: &str) {
        let (answer, reason) = self.answer(&["--base", base, "--head", head]);
        assert!(!answer && reason.contains(why), "{what}: {answer} {reason}");
    }
}

#[test]
fn a_version_bump_alone_is_one_in_one_commit_in_several_and_in_a_merge_commit() {
    let Some(repo) = Repo::new() else { return };
    let head = repo.changed(&repo.start, Repo::bump);
    repo.assert_bump(&repo.start, &head);

    // As CI looks at it: the merge commit against main, which moved on meanwhile.
    repo.git(&["checkout", "-q", "main"]);
    repo.write("src/lib.rs", "two\n");
    repo.commit();
    repo.git(&["merge", "-q", "--no-ff", "-m", "m", "pull"]);
    repo.assert_bump("HEAD^1", "HEAD");

    // Only the whole diff counts: a file changed and changed back isn't in it.
    repo.changed(&repo.start, |repo| {
        repo.write("Cargo.toml", &bumped(MANIFEST, 0));
        repo.write("src/lib.rs", "two\n");
    });
    repo.write("Cargo.lock", &bumped(LOCK, 0));
    repo.write("src/lib.rs", "one\n");
    let head = repo.commit();
    repo.assert_bump(&repo.start, &head);
    repo.assert_not("the last commit", "HEAD^1", &head, "src/lib.rs");

    // Windows line endings that stay as they were are no change.
    let crlf = |text: &str| text.replace('\n', "\r\n");
    let base = repo.changed(&repo.start, |repo| {
        repo.write("Cargo.toml", &crlf(MANIFEST));
        repo.write("Cargo.lock", &crlf(LOCK));
    });
    let head = repo.changed(&base, |repo| {
        repo.write("Cargo.toml", &crlf(&bumped(MANIFEST, 0)));
        repo.write("Cargo.lock", &crlf(&bumped(LOCK, 0)));
    });
    repo.assert_bump(&base, &head);
}

#[test]
fn a_bump_with_any_other_changed_line_or_another_version_is_not_one() {
    let Some(repo) = Repo::new() else { return };
    let manifest = bumped(MANIFEST, 0);
    let lock = bumped(LOCK, 0);
    let cases = [
        (
            "a dependency's version in Cargo.toml too",
            bumped(&manifest, 1),
            lock.clone(),
            "Cargo.toml has 2 changed lines",
        ),
        (
            "a dependency's version in Cargo.toml instead",
            bumped(MANIFEST, 2),
            lock.clone(),
            "Cargo.toml's changed line isn't this package's version",
        ),
        (
            "a version line in a text in Cargo.toml instead",
            bumped(MANIFEST, 1),
            lock.clone(),
            "Cargo.toml's changed line isn't this package's version",
        ),
        (
            "a dependency's version in Cargo.lock too",
            manifest.clone(),
            bumped(&lock, 2),
            "Cargo.lock has 2 changed lines",
        ),
        (
            "a dependency of the same name in Cargo.lock instead",
            manifest.clone(),
            bumped(LOCK, 1),
            "Cargo.lock's changed line isn't this package's version",
        ),
        (
            "another package without a source in Cargo.lock instead",
            manifest.clone(),
            bumped(LOCK, 2),
            "Cargo.lock's changed line isn't this package's version",
        ),
        (
            "a changed line elsewhere in Cargo.toml",
            manifest.replace("2024", "2021"),
            lock.clone(),
            "Cargo.toml has 2 changed lines",
        ),
        (
            "a changed comment",
            manifest.replace("The other", "Another"),
            lock.clone(),
            "Cargo.toml has 2 changed lines",
        ),
        (
            "a comment added to the version's line",
            manifest.replacen(NEW, &format!("{NEW} # new"), 1),
            lock.clone(),
            "Cargo.toml's changed line isn't only a version",
        ),
        (
            "an added blank line",
            manifest.clone(),
            format!("{lock}\n"),
            "Cargo.lock has lines added or removed",
        ),
        (
            "the version's line ending",
            manifest.replacen(NEW, &format!("{NEW}\r"), 1),
            lock.clone(),
            "Cargo.toml's changed line isn't only a version",
        ),
        (
            "another line's ending",
            manifest.clone(),
            lock.replacen("version = 4\n", "version = 4\r\n", 1),
            "Cargo.lock has 2 changed lines",
        ),
        (
            "different new versions",
            manifest.clone(),
            lock.replacen("0.2.0", "0.3.0", 1),
            "the versions differ",
        ),
        (
            "only Cargo.toml",
            manifest.clone(),
            LOCK.to_owned(),
            "Cargo.lock didn't change",
        ),
        (
            "only Cargo.lock",
            MANIFEST.to_owned(),
            lock.clone(),
            "Cargo.toml didn't change",
        ),
    ];
    for (what, manifest, lock, why) in cases {
        let head = repo.changed(&repo.start, |repo| {
            repo.write("Cargo.toml", &manifest);
            repo.write("Cargo.lock", &lock);
        });
        repo.assert_not(what, &repo.start, &head, why);
    }

    let base = repo.changed(&repo.start, |repo| {
        repo.write("Cargo.lock", &LOCK.replacen("0.1.0", "0.0.9", 1));
    });
    let head = repo.changed(&base, Repo::bump);
    repo.assert_not(
        "different old versions",
        &base,
        &head,
        "the versions differ",
    );
    repo.assert_not("no change", &head, &head, "Cargo.toml didn't change");
}

#[test]
fn a_bump_with_another_file_a_rename_or_a_new_mode_is_not_one() {
    let Some(repo) = Repo::new() else { return };
    type Change = fn(&Repo);
    let cases: [(&str, Change, &str); 5] = [
        (
            "a changed file",
            |repo| repo.write("src/lib.rs", "two\n"),
            "src/lib.rs",
        ),
        (
            "another crate's Cargo.toml",
            |repo| repo.write("sub/Cargo.toml", MANIFEST),
            "sub/Cargo.toml",
        ),
        (
            "a deleted file",
            |repo| std::fs::remove_file(repo.path("src/lib.rs")).unwrap(),
            "src/lib.rs",
        ),
        (
            "Cargo.lock moved",
            |repo| {
                std::fs::create_dir(repo.path("sub")).unwrap();
                std::fs::rename(repo.path("Cargo.lock"), repo.path("sub/Cargo.lock")).unwrap();
            },
            "sub/Cargo.lock",
        ),
        (
            "Cargo.lock deleted",
            |repo| std::fs::remove_file(repo.path("Cargo.lock")).unwrap(),
            "Cargo.lock wasn't only modified",
        ),
    ];
    for (what, change, why) in cases {
        let head = repo.changed(&repo.start, |repo| {
            repo.bump();
            change(repo);
        });
        repo.assert_not(what, &repo.start, &head, why);
    }

    repo.changed(&repo.start, Repo::bump);
    // In the index alone: Windows has no such mode on disk.
    repo.git(&["update-index", "--chmod=+x", "Cargo.toml"]);
    repo.git(&["commit", "-qm", "mode"]);
    let why = "Cargo.toml wasn't only modified: M, 100644 to 100755";
    repo.assert_not("a new mode", &repo.start, "HEAD", why);
}

#[test]
fn a_missing_or_unreadable_commit_or_file_is_not_a_bump_and_no_error() {
    let Some(repo) = Repo::new() else { return };
    let base = repo.start.as_str();
    let head = repo.changed(base, Repo::bump);
    let head = head.as_str();
    repo.assert_bump(base, head);

    let blob = repo.git(&["rev-parse", &format!("{base}:Cargo.toml")]);
    let zeros = "0".repeat(40);
    for unknown in [
        zeros.as_str(),
        "no-such-branch",
        &blob,
        "^HEAD",
        "HEAD^1..HEAD",
    ] {
        repo.assert_not(unknown, unknown, head, "the base commit");
        repo.assert_not(unknown, base, unknown, "the head commit");
    }
    let missing: [(&[&str], &str); 7] = [
        (&[], "no base commit was given"),
        (&["--head", head], "no base commit was given"),
        (&["--base", base], "no head commit was given"),
        (&["--base", "", "--head", head], "no base commit was given"),
        // An unset variable without quotes.
        (&["--base", "--head", head], "no base commit was given"),
        (&["--base=--all", "--head", head], "the base commit"),
        (&["--base", base, "--head", head, "-x"], "unknown arguments"),
    ];
    for (args, why) in missing {
        let (answer, reason) = repo.answer(args);
        assert!(!answer && reason.contains(why), "{args:?}: {reason}");
    }
    let args = ["--base", base, "--head", head];
    let (answer, reason) = repo.answer_in(repo.dir.path(), &args);
    assert!(!answer, "outside a repository: {reason}");

    let broken = |text: &str| format!("{text}not toml\n");
    let bad_base = repo.changed(base, |repo| {
        repo.write("Cargo.toml", &broken(MANIFEST));
    });
    let bad_head = repo.changed(&bad_base, |repo| {
        repo.write("Cargo.toml", &broken(&bumped(MANIFEST, 0)));
        repo.write("Cargo.lock", &bumped(LOCK, 0));
    });
    let why = "Cargo.toml can't be parsed";
    repo.assert_not("a file that isn't TOML", &bad_base, &bad_head, why);

    // The base's commit is there, but not its Cargo.toml.
    let object = repo.path(&format!(".git/objects/{}/{}", &blob[..2], &blob[2..]));
    std::fs::rename(object, repo.dir.path().join("lost")).unwrap();
    repo.assert_not("a lost file", base, head, "git cat-file failed");
}
