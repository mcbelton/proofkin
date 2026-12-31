//! A running plan's squads as its owner has them now (#1943): each step is placed with its
//! squad's members as they are when it is placed, not as they were when the run started.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::SquadStore;

/// The squads a run places its steps with: read again from its owner's squads file, so a
/// member added since the run started takes its next steps and one removed takes none.
pub(super) struct LiveSquads {
    /// Its owner's squads file (`squads.json`); none for a run without an owner profile.
    path: Option<PathBuf>,
    read: Mutex<Read>,
}

/// What the squads file held when last read, and the squads it gave.
struct Read {
    bytes: Option<Vec<u8>>,
    squads: Arc<SquadStore>,
}

impl LiveSquads {
    pub(super) fn new(started: &SquadStore, path: Option<PathBuf>) -> Self {
        Self {
            read: Mutex::new(Read {
                bytes: None,
                squads: Arc::new(started.clone()),
            }),
            path,
        }
    }

    /// The squads as saved now. A file that is missing or can't be read or parsed leaves them
    /// as last read, at first those the run started with.
    pub(super) fn now(&self) -> Arc<SquadStore> {
        let mut read = self.read.lock().unwrap();
        let Some(path) = &self.path else {
            return read.squads.clone();
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return read.squads.clone();
            }
            Err(error) => {
                eprintln!("could not read {}: {error}", path.display());
                return read.squads.clone();
            }
        };
        if read.bytes.as_ref() != Some(&bytes) {
            match serde_json::from_slice::<SquadStore>(&bytes) {
                Ok(squads) => read.squads = Arc::new(squads),
                // Reported once, until the file changes again.
                Err(error) => eprintln!("could not parse {}: {error}", path.display()),
            }
            read.bytes = Some(bytes);
        }
        read.squads.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn squad(members: &[&str]) -> SquadStore {
        let mut squads = SquadStore::default();
        squads
            .set(
                "devboxes",
                members.iter().map(|m| (*m).to_owned()).collect(),
            )
            .unwrap();
        squads
    }

    /// Issue #1943: the squads change as their file does. Before there is a file they are those
    /// the run started with, and a file that doesn't parse or is gone leaves them as last read.
    #[test]
    fn a_runs_squads_follow_their_file_as_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("squads.json");
        let started = squad(&["w1"]);
        let live = LiveSquads::new(&started, Some(path.clone()));
        assert_eq!(*live.now(), started, "no file yet");
        squad(&["w1", "w2"]).save(&path).unwrap();
        assert_eq!(*live.now(), squad(&["w1", "w2"]));
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(*live.now(), squad(&["w1", "w2"]), "kept as last read");
        squad(&["w2"]).save(&path).unwrap();
        assert_eq!(*live.now(), squad(&["w2"]));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(*live.now(), squad(&["w2"]), "kept as last read");
        let fixed = LiveSquads::new(&started, None);
        assert_eq!(*fixed.now(), started, "a run without an owner profile");
    }
}
