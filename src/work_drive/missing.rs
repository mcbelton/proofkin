//! Whether the drive a profile's work is on is missing (#5056): its work folder's, or that of a
//! toolchain cache a variable puts there. The tools and folders on it are gone with it, so their
//! own advice (install Rust) would be false.

use std::fmt;
use std::path::Path;

use super::{CACHES, load_record, mounted, there};
use crate::llm::policy::tools::{GIT, NODE, RUST};
use crate::profile::Profile;
use crate::work_folders::{Os, OsFacts, joined, plain};

/// A drive that isn't mounted, and what that takes away. It displays as the one line its owner
/// reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDrive {
    pub letter: char,
    /// The profile whose setup mounts it.
    pub profile: String,
    /// CARGO_HOME or RUSTUP_HOME is on it.
    rust: bool,
    /// `PATH` has a folder on it, besides Cargo's.
    on_path: bool,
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
        )
    }
}

impl MissingDrive {
    /// Whether the drive explains why `tool`, by its name in
    /// [`TOOLS`](crate::llm::policy::tools::TOOLS), isn't found. Never for one installed in
    /// Program Files, or by Visual Studio.
    pub fn explains(&self, tool: &str) -> bool {
        match tool {
            tool if tool == RUST.name => self.rust,
            tool if tool == NODE.name || tool == GIT.name => self.on_path,
            _ => false,
        }
    }

    /// Whether the drive explains why a program isn't on `PATH`.
    pub fn explains_path(&self) -> bool {
        self.on_path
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

/// The drive of `profile`'s work folder, else of a toolchain cache that a variable moved, when
/// Windows has no such drive now. `home` is the Proofkin home, whose record tells the setup's
/// own drive from another volume on its letter. None when each drive is there, even without the
/// folder on it, and on other systems.
pub fn missing_drive(profile: &Profile, facts: &dyn OsFacts, home: &Path) -> Option<MissingDrive> {
    if facts.os() != Os::Windows {
        return None;
    }
    let made = load_record(home).ok().flatten().and_then(|r| r.drive);
    let gone = |letter: &char| {
        let root = joined(Os::Windows, Path::new(&format!("{letter}:\\")), &[]);
        let there = there(facts, &root);
        match made.as_ref().is_some_and(|drive| drive.letter == *letter) {
            true => !mounted(facts, &root, there),
            false => !there,
        }
    };
    let env = profile.work_dir_env();
    let work_folder = profile.work_dir_setting_with(env.as_deref());
    let variable = |name: &str| letter_of(Path::new(&facts.var(name)?));
    let letter = work_folder
        .and_then(|set| letter_of(&set.path))
        .into_iter()
        .chain(CACHES.iter().filter_map(|(_, name, _)| variable(name)))
        .find(gone)?;
    let cargo = facts.var("CARGO_HOME").map(|home| {
        let bin = joined(Os::Windows, Path::new(&home), &["bin"]);
        bin.to_string_lossy().into_owned()
    });
    let path = facts.var("PATH").unwrap_or_default();
    let on_path = path
        .split(';')
        .map(|folder| folder.trim().trim_matches('"'))
        .filter(|folder| letter_of(Path::new(folder)) == Some(letter))
        .any(|folder| {
            let folder = folder.trim_end_matches(['\\', '/']);
            !cargo
                .as_deref()
                .is_some_and(|cargo| cargo.eq_ignore_ascii_case(folder))
        });
    Some(MissingDrive {
        letter,
        profile: profile.name.clone(),
        rust: ["CARGO_HOME", "RUSTUP_HOME"]
            .iter()
            .any(|name| variable(name) == Some(letter)),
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
            assert_eq!(explained, [false, node, node, true, false, false]);
            assert_eq!(missing.explains_path(), node);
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

        let drive = made_drive(Path::new(r"C:\D\w.vhdx"));
        save_record(home.path(), &recorded(&drive, Path::new(r"W:\proofkin"))).unwrap();
        assert_eq!(missing(None, &only_volume).unwrap().letter, 'W');
        let mounted = there.volume(r"W:\", r"W:\", "ReFS");
        assert_eq!(missing(None, &mounted), None);
    }
}
