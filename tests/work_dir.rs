//! The work folder as the program reads it (#2268): `PROOFKIN_WORK_DIR` for the profiles of the
//! Proofkin home it runs with, and `proofkin profile set work-dir`, which wins. The test changes
//! this process's environment, so it is the only one in this binary.

use std::path::Path;
use std::process::{Command, Stdio};

use proofkin::Profile;

/// Runs `proofkin profile set work-dir <value> --profile p` in this process's environment:
/// whether it succeeded, and what it printed and said on stderr.
fn set_work_dir(value: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["profile", "set", "work-dir", value, "--profile", "p"])
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (out.status.success(), said(&out.stdout), said(&out.stderr))
}

/// #2268: PROOFKIN_WORK_DIR puts the worktrees and clones of the Proofkin home's profiles in
/// `<folder>/worktrees/<profile>` and `<folder>/repos/<profile>`, not a profile's opened
/// elsewhere; the profile's own setting, which `proofkin profile set work-dir` saves, wins over
/// it, and moves the profile's clone there with its shared folder; an empty one goes back to
/// the variable; one that isn't an absolute path is refused, changing nothing.
#[test]
fn proofkin_work_dir_applies_to_the_homes_profiles_and_the_profiles_own_setting_wins() {
    let root = tempfile::tempdir().unwrap();
    let (home, env) = (root.path().join("home"), root.path().join("env"));
    // SAFETY: this binary's one test changes its environment before it starts anything.
    unsafe {
        std::env::set_var("PROOFKIN_HOME", &home);
        std::env::set_var("PROOFKIN_WORK_DIR", &env);
        std::env::remove_var("P2PAGENTS_HOME");
    }
    let profile = Profile::open("p").unwrap();
    profile.save().unwrap();
    let in_folder = |folder: &Path| (folder.join("worktrees/p"), folder.join("repos/p"));
    let folders = |profile: &Profile| (profile.worktrees_dir(), profile.repos_dir());
    assert_eq!(folders(&profile), in_folder(&env));
    let elsewhere = Profile::open_in(&root.path().join("elsewhere/profiles"), "p").unwrap();
    assert_eq!(
        folders(&elsewhere),
        (
            root.path().join("elsewhere/.proofkin-worktrees/p"),
            root.path().join("elsewhere/.proofkin-repos/p")
        )
    );

    // A folder shared from the variable's clones folder.
    let clone = env.join("repos/p/notes");
    std::fs::create_dir_all(&clone).unwrap();
    std::fs::write(clone.join("readme.txt"), "notes").unwrap();
    profile
        .update_shares(|shares| {
            shares.add("notes", &clone, proofkin::Access::ReadOnly)?;
            Ok(())
        })
        .unwrap();

    let own = root.path().join("own");
    let (ok, said, error) = set_work_dir(&own.to_string_lossy());
    assert!(ok, "{error}");
    assert!(
        said.starts_with(&format!(
            "profile 'p': its work folder is {}, its own setting\n",
            own.display()
        )),
        "{said}"
    );
    let profile = profile.reload().unwrap();
    assert_eq!(folders(&profile), in_folder(&own));
    let moved = own.join("repos/p/notes");
    assert_eq!(
        std::fs::read_to_string(moved.join("readme.txt")).unwrap(),
        "notes"
    );
    assert!(!clone.exists());
    let shared = profile.shares().unwrap().get("notes").unwrap().path.clone();
    assert_eq!(
        std::fs::canonicalize(shared).unwrap(),
        std::fs::canonicalize(&moved).unwrap()
    );

    let (ok, _, error) = set_work_dir("relative");
    assert!(!ok);
    assert!(error.contains("must be an absolute path"), "{error}");
    assert_eq!(folders(&profile.reload().unwrap()), in_folder(&own));

    let (ok, said, error) = set_work_dir("");
    assert!(ok, "{error}");
    assert!(
        said.starts_with(&format!(
            "profile 'p': it has no work folder of its own, so PROOFKIN_WORK_DIR's applies: {}\n",
            env.display()
        )),
        "{said}"
    );
    assert_eq!(folders(&profile.reload().unwrap()), in_folder(&env));
    assert!(clone.join("readme.txt").is_file());
}
