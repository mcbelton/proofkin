use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;

use super::{Agent, Event, PeerLoad};
use crate::profile::Profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseSource {
    You,
    Owner,
}

impl PauseSource {
    pub fn reason(self) -> &'static str {
        match self {
            Self::You => "paused by you",
            Self::Owner => "paused by its owner",
        }
    }

    pub fn notice(self, name: &str, paused: bool) -> String {
        match (self, paused) {
            (Self::You, true) => format!("You paused {name}: it gets no new work from this agent"),
            (Self::You, false) => {
                format!("You resumed {name}: it can get new work from this agent")
            }
            (Self::Owner, true) => format!("{name} was paused by its owner"),
            (Self::Owner, false) => format!("{name} was resumed by its owner"),
        }
    }
}

#[derive(Debug)]
pub struct PeerPaused {
    pub name: String,
    pub source: PauseSource,
}

impl PeerPaused {
    pub(crate) fn waiting(&self) -> String {
        format!(
            "waiting for {} to resume: {}",
            self.name,
            self.source.reason()
        )
    }
}

impl fmt::Display for PeerPaused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} is {}", self.name, self.source.reason())
    }
}

impl std::error::Error for PeerPaused {}

pub(super) fn peer_pause(name: &str, local: bool, load: Option<PeerLoad>) -> Option<PeerPaused> {
    let source = if local {
        PauseSource::You
    } else if load.is_some_and(|load| load.paused) {
        PauseSource::Owner
    } else {
        return None;
    };
    Some(PeerPaused {
        name: name.to_owned(),
        source,
    })
}

impl Agent {
    pub fn paused(&self) -> bool {
        self.inner.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, profile: &Profile, paused: bool) -> Result<()> {
        profile.set_paused(paused)?;
        self.refresh_pause(profile)
    }

    pub fn set_peer_paused(&self, profile: &Profile, peer: &str, paused: bool) -> Result<()> {
        profile.set_peer_paused(peer, paused)?;
        self.refresh_peer_pauses(profile)
    }

    /// The private pause of an allowlisted peer, even if it is offline.
    pub fn local_peer_pause(&self, peer: &str) -> Option<PeerPaused> {
        let trust = self.inner.trust.lock().unwrap();
        let entry = trust
            .get_by_name(peer)
            .or_else(|| trust.get(&peer.parse().ok()?))?;
        peer_pause(&entry.name, entry.paused, None)
    }

    pub(super) fn refresh_pause(&self, profile: &Profile) -> Result<()> {
        let _transition = self.inner.controls.transition.lock().unwrap();
        // Serialize the read and broadcast with other Load updates, including on connect.
        let slots = self.inner.slots.lock().unwrap();
        let config = profile.reload()?.config;
        let paused = config.paused || config.standby;
        // begin_serving uses this lock too: the announcement goes out before a refusal.
        let peers = self.inner.peers.lock().unwrap();
        let changed = self.inner.controls.standby.send_if_modified(|standby| {
            let old = *standby;
            *standby = config.standby;
            old != *standby
        });
        if changed && config.standby {
            self.inner.controls.work_stopped.send_replace(());
        }
        if self.inner.paused.swap(paused, Ordering::Relaxed) != paused {
            let serves = self.inner.executor.is_some();
            for (peer, handle) in peers.iter() {
                let _ = handle.tx.send(slots.load_for(peer, serves, paused));
            }
            let _ = self.inner.events.send(Event::PauseChanged { paused });
        }
        drop(peers);
        drop(slots);
        if changed {
            if config.standby {
                self.inner.entered_standby();
            } else {
                self.inner.left_standby();
            }
        }
        Ok(())
    }

    fn refresh_peer_pauses(&self, profile: &Profile) -> Result<()> {
        let mut trust = self.inner.trust.lock().unwrap();
        let saved = profile.trust()?;
        // Only the local scheduling setting changes here; grants and connections are untouched.
        for peer in &mut trust.peers {
            if let Some(entry) = saved.get(&peer.id)
                && peer.paused != entry.paused
            {
                peer.paused = entry.paused;
                let _ = self.inner.events.send(Event::PeerPauseChanged {
                    name: peer.name.clone(),
                    paused: peer.paused,
                    source: PauseSource::You,
                });
            }
        }
        Ok(())
    }

    fn publish_peer_pause_reports(
        &self,
        profile: &Profile,
        published: &mut BTreeSet<iroh::EndpointId>,
    ) -> Result<()> {
        let current: BTreeSet<_> = self
            .inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, peer)| peer.load.is_some_and(|load| load.paused).then_some(*id))
            .collect();
        if current != *published {
            crate::store::write_atomic(
                &profile.peer_pause_reports_path(),
                &serde_json::to_vec(&current)?,
            )?;
            *published = current;
        }
        Ok(())
    }

    pub(super) fn watch_pause(&self, profile: Profile) {
        let agent = self.clone();
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let mut reported = None;
            let mut published = BTreeSet::new();
            loop {
                let own = agent.refresh_pause(&profile);
                let peers = agent.refresh_peer_pauses(&profile);
                let published = agent.publish_peer_pause_reports(&profile, &mut published);
                let error = own
                    .and(peers)
                    .and(published)
                    .err()
                    .map(|error| error.to_string());
                if error != reported
                    && let Some(error) = &error
                {
                    eprintln!("could not reload the pause settings: {error}");
                }
                reported = error;
                tokio::select! {
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            }
        });
    }
}
