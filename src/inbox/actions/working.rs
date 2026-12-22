//! The requests a handler's run works on now (#3523), before it keeps anything of its own: its
//! model may take a while to answer, and only then does the run keep a run, drafts or a follow.
//! A run marks its request in `inbox/working.json` as it starts, under the requests' lock, and
//! only while the request is in the Inbox; it takes its mark back as it ends, however it ends.
//! A delete looks at the marks under the same lock (see [`super::at_work`]), so a request isn't
//! deleted while a run on it is under way, and no run starts on one deleted. A mark the agent
//! couldn't take back, as it stopped, lasts [`MAX_WORK_SECS`] at most.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::inbox::Requests;
use crate::profile::Profile;

/// The file the marks are kept in, in the profile's Inbox folder.
pub const FILE: &str = "working.json";

/// How long a mark lasts at most, in seconds: a handler's run takes less.
pub const MAX_WORK_SECS: u64 = 60 * 60;

/// A handler's run under way on a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    /// The handler, by the kind it handles.
    pub handler: String,
    /// The request, by its ID.
    pub request: String,
    /// When the run started, in seconds since the Unix epoch.
    pub since: u64,
    /// The mark's own ID, which only its run holds.
    pub key: String,
}

/// The marks, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Working {
    #[serde(default)]
    pub working: Vec<Mark>,
}

impl Working {
    /// Where `profile` keeps them.
    fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// Changes `profile`'s marks with `change` under their lock, and writes them, owner-only,
    /// when they changed.
    fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let path = Self::path(profile);
        let _lock = crate::inbox::lock(&path)?;
        let mut working: Self = crate::inbox::read(&path)?;
        let before = working.clone();
        let result = change(&mut working);
        if working != before {
            crate::inbox::write(&path, &working)?;
        }
        Ok(result)
    }
}

/// A run's mark on its request, taken back as it goes (see [`start`]).
pub struct Guard<'a> {
    profile: &'a Profile,
    key: String,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let key = &self.key;
        if let Err(e) = Working::update(self.profile, |w| w.working.retain(|m| &m.key != key)) {
            eprintln!("warning: an Inbox handler's mark on its request wasn't taken back: {e:#}");
        }
    }
}

/// Marks at `now`, in seconds since the Unix epoch, that the handler of the kind `handler` runs
/// on request `request` of `profile`'s Inbox, until the mark returned goes; `None`, marking
/// nothing, when the request is no longer in the Inbox, as it was deleted.
pub fn start<'a>(
    profile: &'a Profile,
    handler: &str,
    request: &str,
    now: u64,
) -> Result<Option<Guard<'a>>> {
    let key = Requests::update(profile, |requests| {
        if requests.get(request).is_none() {
            return Ok(None);
        }
        let key = uuid::Uuid::new_v4().simple().to_string();
        Working::update(profile, |w| {
            w.working
                .retain(|m| now.saturating_sub(m.since) <= MAX_WORK_SECS);
            w.working.push(Mark {
                handler: handler.to_owned(),
                request: request.to_owned(),
                since: now,
                key: key.clone(),
            });
        })?;
        Ok(Some(key))
    })?;
    Ok(key.map(|key| Guard { profile, key }))
}

/// The mark of a handler's run under way at `now` on request `request` of `profile`'s Inbox,
/// if there is one. It reads only `profile`'s files.
pub fn of(profile: &Profile, request: &str, now: u64) -> Option<Mark> {
    let working: Working = crate::inbox::read(&Working::path(profile)).ok()?;
    working
        .working
        .into_iter()
        .find(|m| m.request == request && now.saturating_sub(m.since) <= MAX_WORK_SECS)
}
