//! Whether the drive a profile's work is on is missing (#5056): its work folder's, or that of a
//! toolchain cache a variable puts there. The tools and folders on it are gone with it, so their
//! own advice (install Rust) would be false.

use std::fmt;
use std::path::Path;

use super::{CACHES, load_record, mounted, there};
use crate::llm::policy::tools::{GIT, NODE, RUST};
use crate::profile::Profile;
use crate::work_folders::{Os, OsFacts, joined, plain};

/// A drive that isn't mounted, with any others that aren't either, and what they take away
/// together. It displays as the one line its owner reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDrive {
    pub letter: char,
    /// The other drives of the work folder and the caches that aren't mounted.
    others: Vec<char>,
    /// The profile whose setup mounts it.
    pub profile: String,
    /// CARGO_HOME or RUSTUP_HOME is on one of them.
    rust: bool,
    /// RUSTUP_HOME is on one of them.
    toolchains: bool,
    /// What the folders `PATH` has on them, besides Cargo's, are named for (see [`named_for`]).
    on_path: Vec<String>,
}

impl fmt::Display for MissingDrive {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self {
            letter, profile, ..
        } = self;
        write!(
            f,
            "The work drive {letter}: isn't mounted: restart Windows, or run `proofkin setup \
             work-drive --profile {profile}`"
        )?;
        if !self.others.is_empty() {
            let others: Vec<String> = self
                .others
                .iter()
                .map(|other| format!("{other}:"))
                .collect();
            write!(f, ". Not mounted either: {}", others.join(", "))?;
        }
        Ok(())
    }
}

impl MissingDrive {
    /// Whether the drive explains why `tool`, by its name in
    /// [`TOOLS`](crate::llm::policy::tools::TOOLS), isn't found. Never for one installed in
    /// Program Files, or by Visual Studio.
    pub fn explains(&self, tool: &str) -> bool {
        match tool {
            tool if tool == RUST.name => self.rust,
            tool if tool == NODE.name => self.explains_program("node"),
            tool if tool == GIT.name => self.explains_program("git"),
            _ => false,
        }
    }

    /// Whether the drive explains why `program` isn't on `PATH`: only when a folder `PATH` has
    /// on the drive is named for it, as `W:\node` is. Nobody can tell what one such as
    /// `W:\tools` held.
    pub fn explains_program(&self, program: &str) -> bool {
        let others: &[&str] = match program {
            // npm comes with Node.js.
            "node" | "npm" => &["node", "nodejs", "nvm", "fnm", "volta"],
            "python" => &["pyenv", "pyenv-win"],
            "go" => &["golang"],
            "java" => &["jdk", "jre", "openjdk"],
            "mvn" => &["maven", "apache-maven"],
            _ => &[],
        };
        let named = |name: &String| name == program || others.contains(&name.as_str());
        self.on_path.iter().any(named)
    }

    /// Whether `path` is on one of the drives that aren't mounted.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        letter_of(path).is_some_and(|on| on == self.letter || self.others.contains(&on))
    }

    /// Whether rustup's toolchains are on the drive, so that a rustup elsewhere finds none.
    pub fn has_toolchains(&self) -> bool {
        self.toolchains
    }
}

/// The letter of the drive `path` names, in upper case, by Windows' rules on any OS. None for a
/// relative path or a network share.
fn letter_of(path: &Path) -> Option<char> {
    let path = plain(path);
    let text = path.to_str()?;
    match text.as_bytes() {
        [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase().into())
        }
        _ => None,
    }
}

/// The names in `path`, the same for each way Windows lets one write it: in any case, with
/// either slash, more than one or one at the end.
fn parts(path: &Path) -> Vec<String> {
    let text = plain(path).to_string_lossy().to_lowercase();
    text.split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What the folder of these [`parts`] is named for, without its version: `node` for
/// `W:\node-v24.1.0`, `git` for `W:\Git\cmd`. None for a drive, or only such a subfolder on it.
fn named_for(parts: &[String]) -> Option<String> {
    let separators = ['-', '_', '.', ' '];
    let names = parts.iter().skip(1).rev().map(|folder| {
        let version = folder.find(|c: char| c.is_ascii_digit());
        let name = &folder[..version.unwrap_or(folder.len())];
        let name = match name.strip_suffix('v') {
            Some(rest) if version.is_some() && (rest.is_empty() || rest.ends_with(separators)) => {
                rest
            }
            _ => name,
        };
        name.trim_end_matches(separators)
    });
    let inner = [
        "", "bin", "cmd", "scripts", "shims", "current", "usr", "mingw",
    ];
    names
        .filter(|name| !inner.contains(name))
        .map(str::to_owned)
        .next()
}

/// The drive of `profile`'s work folder, else of a toolchain cache that a variable moved, when
/// Windows has no such drive now, with the others of these drives that it doesn't have. `home` is
/// the Proofkin home, whose record tells the setup's own drive from another volume on its letter. None when each drive is there, even without the
/// folder on it, and on other systems.
pub fn missing_drive(profile: &Profile, facts: &dyn OsFacts, home: &Path) -> Option<MissingDrive> {
    if facts.os() != Os::Windows {
        return None;
    }
    let made = load_record(home).ok().flatten().and_then(|r| r.drive);
    let gone = |letter: &char| {
        let root = joined(Os::Windows, Path::new(&format!("{letter}:\\")), &[]);
        let there = there(facts, &root);
        match made.as_ref().filter(|drive| drive.letter == *letter) {
            Some(drive) => !mounted(facts, drive, &root, there),
            None => !there,
        }
    };
    let env = profile.work_dir_env();
    let work_folder = profile.work_dir_setting_with(env.as_deref());
    let variable = |name: &str| letter_of(Path::new(&facts.var(name)?));
    let letters = work_folder
        .and_then(|set| letter_of(&set.path))
        .into_iter()
        .chain(CACHES.iter().filter_map(|(_, name, _)| variable(name)));
    let mut lost: Vec<char> = Vec::new();
    for letter in letters {
        if !lost.contains(&letter) && gone(&letter) {
            lost.push(letter);
        }
    }
    let (&letter, others) = lost.split_first()?;
    let is_lost = |letter: Option<char>| letter.is_some_and(|letter| lost.contains(&letter));
    let cargo = facts
        .var("CARGO_HOME")
        .map(|home| parts(&joined(Os::Windows, Path::new(&home), &["bin"])));
    let path = facts.var("PATH").unwrap_or_default();
    let on_path = path
        .split(';')
        .map(|folder| folder.trim().trim_matches('"'))
        .map(Path::new)
        .filter(|folder| is_lost(letter_of(folder)))
        .map(parts)
        .filter(|folder| cargo.as_ref() != Some(folder))
        .filter_map(|folder| named_for(&folder))
        .collect();
    Some(MissingDrive {
        letter,
        others: others.to_vec(),
        profile: profile.name.clone(),
        rust: ["CARGO_HOME", "RUSTUP_HOME"]
            .iter()
            .any(|name| is_lost(variable(name))),
        toolchains: is_lost(variable("RUSTUP_HOME")),
        on_path,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::work_drive::save_record;
    use crate::work_drive::tests::{made_drive, recorded};
    use crate::work_folders::fake::Fake;

    /// Profile `name` in the Proofkin home `home`, with this work folder.
    fn profile_in(home: &Path, name: &str, work_dir: Option<&str>) -> Profile {
        let mut profile = Profile::open_in(&home.join("profiles"), name).unwrap();
        profile.config.work_dir = work_dir.map(Into::into);
        profile
    }

    /// Windows with only C:, Rust's homes on W:, and this `PATH`.
    fn rust_on_w(path: &str) -> Fake {
        Fake::new(Os::Windows)
            .exists(&[r"C:\Windows"])
            .var("CARGO_HOME", r"W:\proofkin\caches\cargo")
            .var("RUSTUP_HOME", r"W:\proofkin\caches\rustup")
            .var("PATH", path)
    }

    /// W:, missing, with Rust's homes on it and, `with_node`, a folder of `PATH`.
    pub(crate) fn missing_w(with_node: bool) -> MissingDrive {
        let home = tempfile::tempdir().unwrap();
        let path = match with_node {
            true => r"C:\Windows;W:\proofkin\caches\cargo\bin;W:\node",
            false => r"C:\Windows;W:\proofkin\caches\cargo\bin\",
        };
        let profile = profile_in(home.path(), "p", None);
        missing_drive(&profile, &rust_on_w(path), home.path()).unwrap()
    }

    /// #5056: the work folder's drive, without the setup's record.
    #[test]
    fn a_missing_work_folder_drive_is_named_with_its_profile_and_the_way_back() {
        let home = tempfile::tempdir().unwrap();
        let facts = Fake::new(Os::Windows).exists(&[r"C:\Windows"]);
        for (name, work_dir, letter) in [
            ("belton", r"z:\proofkin", 'Z'),
            ("boss", r"\\?\Y:\work", 'Y'),
        ] {
            let profile = profile_in(home.path(), name, Some(work_dir));
            let missing = missing_drive(&profile, &facts, home.path()).unwrap();
            assert_eq!(
                missing.to_string(),
                format!(
                    "The work drive {letter}: isn't mounted: restart Windows, or run `proofkin \
                     setup work-drive --profile {name}`"
                )
            );
            for tool in [&RUST, &NODE, &GIT] {
                assert!(!missing.explains(tool.name), "{}", tool.name);
            }
        }
    }

    /// #5056: a cache's drive, with the tools it takes away and no other.
    #[test]
    fn a_missing_cache_drive_explains_only_the_tools_on_it() {
        let (cargo_only, with_node) = (missing_w(false), missing_w(true));
        assert_eq!((cargo_only.letter, cargo_only.profile.as_str()), ('W', "p"));
        for (missing, node) in [(cargo_only, false), (with_node, true)] {
            let explained = crate::llm::policy::tools::TOOLS.map(|t| missing.explains(t.name));
            assert_eq!(explained, [false, node, false, false, true, false, false]);
        }
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path(), "p", None);
        for (path, other) in [
            ("W:/proofkin/caches/cargo/bin", false),
            (r#""w:\Proofkin/caches\\cargo/bin/""#, false),
            (r"\\?\W:\proofkin\caches\cargo\bin", false),
            ("W:/proofkin/caches/cargo/bin;W:/node", true),
        ] {
            let missing = missing_drive(&profile, &rust_on_w(path), home.path()).unwrap();
            assert_eq!(!missing.on_path.is_empty(), other, "{path}");
        }
    }

    /// #5056: with the work folder on one missing drive and the caches on others, each explains
    /// its tools, and the one line names them all.
    #[test]
    fn each_missing_drive_explains_its_tools_though_the_work_folders_is_named_first() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path(), "p", Some(r"W:\work"));
        let facts = || {
            Fake::new(Os::Windows)
                .var("CARGO_HOME", r"X:\cargo")
                .var("RUSTUP_HOME", r"Y:\rustup")
                .var("GOCACHE", r"D:\go")
                .var("PATH", r"X:\cargo\bin;X:\node;D:\Git\cmd")
        };
        let only_d = facts().exists(&[r"D:\"]);
        let missing = missing_drive(&profile, &only_d, home.path()).unwrap();
        assert_eq!(missing.letter, 'W');
        let said = missing.to_string();
        assert!(said.ends_with("`. Not mounted either: X:, Y:"), "{said}");
        assert!(missing.explains(RUST.name) && missing.has_toolchains());
        assert!(missing.explains(NODE.name) && !missing.explains(GIT.name));

        let all_but_w = facts().exists(&[r"D:\", r"X:\", r"Y:\"]);
        let missing = missing_drive(&profile, &all_but_w, home.path()).unwrap();
        assert!(!missing.to_string().contains("either"), "{missing}");
        assert!(!missing.explains(RUST.name) && !missing.has_toolchains());
        assert!(!missing.explains(NODE.name));
    }

    /// #5056: a folder of `PATH` on the drive explains only the programs it is named for.
    #[test]
    fn a_missing_drive_explains_only_the_programs_its_path_folders_are_named_for() {
        let home = tempfile::tempdir().unwrap();
        let profile = profile_in(home.path(), "p", None);
        let programs = [
            "node",
            "npm",
            "pnpm",
            "python",
            "pytest",
            "go",
            "dotnet",
            "java",
            "mvn",
            "git",
            "pre-commit",
            "lefthook",
        ];
        for (path, explained) in [
            (r"W:\node", &["node", "npm"][..]),
            (r"W:\node-v24.1.0-win-x64", &["node", "npm"]),
            (r"W:\nvm\v24.1.0", &["node", "npm"]),
            (r"C:\node;W:\Git\cmd;W:\Git\mingw64\bin", &["git"]),
            (r"W:\Python312\Scripts\", &["python"]),
            (r"W:\jdk-21.0.2\bin;W:/go1.22/bin", &["go", "java"]),
            (r"W:\apache-maven-3.9.6\bin", &["mvn"]),
            (r"W:\tools;W:\;W:\bin", &[]),
            (r"W:\node\my-app\bin;W:\node-app", &[]),
        ] {
            let missing = missing_drive(&profile, &rust_on_w(path), home.path()).unwrap();
            for program in programs {
                assert_eq!(
                    missing.explains_program(program),
                    explained.contains(&program),
                    "{program} by {path}"
                );
            }
        }
    }

    /// #5056: a drive that is there isn't missing, whatever is on it; another volume on the
    /// letter of the setup's own drive isn't that drive.
    #[test]
    fn a_folder_missing_on_a_drive_that_is_there_is_no_missing_drive() {
        let home = tempfile::tempdir().unwrap();
        let missing = |work_dir, facts: &Fake| {
            let profile = profile_in(home.path(), "p", work_dir);
            missing_drive(&profile, facts, home.path())
        };
        let there = rust_on_w("").exists(&[r"W:\"]);
        assert_eq!(missing(Some(r"W:\gone"), &there), None);
        let only_volume = rust_on_w("").volume(r"W:\", r"W:\", "NTFS");
        assert_eq!(missing(Some(r"W:\gone"), &only_volume), None);
        let none_set = Fake::new(Os::Windows);
        assert_eq!(missing(None, &none_set), None);
        assert_eq!(missing(Some(r"\\host\share"), &none_set), None);
        assert_eq!(missing(Some(r"W:\x"), &Fake::new(Os::Linux)), None);

        let mut drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        save_record(home.path(), &recorded(&drive, Path::new(r"W:\proofkin"))).unwrap();
        assert_eq!(missing(None, &only_volume).unwrap().letter, 'W');
        let mounted = there.volume(r"W:\", r"W:\", "ReFS");
        assert_eq!(missing(None, &mounted), None);

        drive.volume = Some(r"\\?\Volume{1}\".to_owned());
        save_record(home.path(), &recorded(&drive, Path::new(r"W:\proofkin"))).unwrap();
        let mounted = mounted.volume_id(r"\\?\Volume{1}\");
        assert_eq!(missing(None, &mounted), None);
        let other_dev_drive = mounted.volume_id(r"\\?\Volume{2}\");
        assert_eq!(missing(None, &other_dev_drive).unwrap().letter, 'W');
    }
}
