use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;

use super::{Agent, Event, PeerHandle, PeerLoad};
use crate::profile::Profile;
use crate::protocol::{ControlState, PeerAvailability, PeerPauseReport};
use crate::settings_history::Origin;
use crate::trust::TrustStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseSource {
    You,
    Owner,
    Request,
}

impl PauseSource {
    pub fn reason(self) -> &'static str {
        match self {
            Self::You => "paused by you",
            Self::Owner => "paused by its owner",
            Self::Request => "paused at your request",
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
            (Self::Request, true) => format!("{name} was paused at your request"),
            (Self::Request, false) => format!("{name} was resumed at your request"),
        }
    }
}

#[derive(Debug)]
pub struct PeerPaused {
    pub name: String,
    pub source: PauseSource,
    pub standby: bool,
}

impl PeerPaused {
    fn reason(&self) -> &'static str {
        match (self.standby, self.source) {
            (true, PauseSource::Request) => "offline at your request",
            (true, _) => "offline (standby)",
            (false, source) => source.reason(),
        }
    }

    pub(crate) fn summary(&self) -> String {
        format!("{} is {}", self.name, self.reason())
    }

    pub(crate) fn waiting(&self) -> String {
        let action = if self.standby {
            "come back online: it's"
        } else {
            "resume:"
        };
        format!("waiting for {} to {action} {}", self.name, self.reason())
    }

    /// A step can cross the announcement and be refused on the wire instead.
    pub(crate) fn from_refusal(agent: &Agent, name: &str, reason: &str) -> Option<Self> {
        let standby = reason == super::peer_control::STANDBY;
        if !standby
            && !reason
                .strip_suffix(" is paused by its owner")
                .is_some_and(crate::profile::name_ok)
        {
            return None;
        }
        let peer = agent.peers().into_iter().find(|peer| peer.name == name);
        if let Some(blocked) = peer
            .as_ref()
            .and_then(super::PeerInfo::pause)
            .filter(|blocked| !standby || blocked.standby)
        {
            return Some(blocked);
        }
        (!standby || peer.is_some_and(|peer| peer.can_control)).then(|| Self {
            name: name.to_owned(),
            source: PauseSource::Owner,
            standby,
        })
    }
}

impl fmt::Display for PeerPaused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let period = if self.standby { "." } else { "" };
        write!(formatter, "{} is {}{period}", self.name, self.reason())
    }
}

impl std::error::Error for PeerPaused {}

pub(super) fn peer_pause(
    name: &str,
    local: bool,
    load: Option<PeerLoad>,
    standby: bool,
    report: Option<PeerPauseReport>,
) -> Option<PeerPaused> {
    let source = if standby {
        if report == Some(PeerPauseReport::AtYourRequest) {
            PauseSource::Request
        } else {
            PauseSource::Owner
        }
    } else if local {
        PauseSource::You
    } else {
        match report {
            Some(PeerPauseReport::AtYourRequest) => PauseSource::Request,
            Some(PeerPauseReport::Paused) => PauseSource::Owner,
            None if load.is_some_and(|load| load.paused) => PauseSource::Owner,
            _ => return None,
        }
    };
    Some(PeerPaused {
        name: name.to_owned(),
        source,
        standby,
    })
}

impl PeerHandle {
    pub(super) fn standby(&self) -> bool {
        self.availability.as_ref().is_some_and(|a| a.standby)
    }

    fn pause_report(&self) -> Option<PeerPauseReport> {
        let report = self.availability.as_ref().and_then(|a| a.pause);
        // A v0.40 peer can acknowledge a request but doesn't report who paused it.
        report.or_else(|| {
            let matches = match self.legacy_control {
                Some(ControlState::Offline) => self.standby(),
                Some(ControlState::Paused) => {
                    !self.standby() && self.load.is_some_and(|load| load.paused)
                }
                _ => false,
            };
            matches.then_some(PeerPauseReport::AtYourRequest)
        })
    }

    pub(super) fn work_availability(&self) -> PeerAvailability {
        let mut availability = self.availability.clone().unwrap_or_default();
        availability.pause = self.pause_report();
        availability
    }

    pub(super) fn pause(&self, local: bool) -> Option<PeerPaused> {
        peer_pause(
            &self.name,
            local,
            self.load,
            self.standby(),
            self.pause_report(),
        )
    }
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
        self.set_peer_paused_from(profile, peer, paused, &Origin::automatic())
    }

    /// [`Agent::set_peer_paused`], recording the change in the settings history as made by
    /// `origin`.
    pub fn set_peer_paused_from(
        &self,
        profile: &Profile,
        peer: &str,
        paused: bool,
        origin: &Origin,
    ) -> Result<()> {
        profile.set_peer_paused_from(peer, paused, origin)?;
        self.refresh_peer_pauses(profile)
    }

    /// A pause known here even without a connection: yours, or a worker on standby.
    pub fn local_peer_pause(&self, peer: &str) -> Option<PeerPaused> {
        let private = {
            let trust = self.inner.trust.lock().unwrap();
            let entry = trust
                .get_by_name(peer)
                .or_else(|| trust.get(&peer.parse().ok()?));
            entry.and_then(|entry| peer_pause(&entry.name, entry.paused, None, false, None))
        };
        private.or_else(|| {
            let worker = self.worker_supervisor()?.worker(peer)?;
            worker.config.standby.then(|| PeerPaused {
                name: worker.name,
                source: if worker.config.availability_requester == Some(self.id()) {
                    PauseSource::Request
                } else {
                    PauseSource::Owner
                },
                standby: true,
            })
        })
    }

    pub(super) fn refresh_pause(&self, profile: &Profile) -> Result<()> {
        let mut requester = self.inner.controls.transition.lock().unwrap();
        // Serialize the read and broadcast with other Load updates, including on connect.
        let mut slots = self.inner.slots.lock().unwrap();
        let config = profile.reload()?.config;
        let limits = config.effective_limits();
        self.inner.apply_limits(limits);
        if let Some(machine) = &self.inner.machine {
            machine.set_owner(
                config.limits,
                config.limit_ranges,
                config.boss_limits.as_ref().map(|boss| boss.name.clone()),
            );
        }
        let resized = slots.set_limits(&limits);
        let reordered = slots.set_honor(config.honor_priority);
        self.inner
            .work_off
            .store(config.work_off, Ordering::Relaxed);
        let paused = config.paused || config.standby;
        *requester = config.availability_requester;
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
        if resized || reordered {
            // More slots may start queued tasks, and the queued tasks may take new turns; the
            // peers' cards show the new numbers and places.
            self.inner.update_slots(|_| {});
        }
        if changed {
            if config.standby {
                self.inner.entered_standby();
            } else {
                self.inner.left_standby();
            }
        }
        Ok(())
    }

    pub(super) fn refresh_peer_pauses(&self, profile: &Profile) -> Result<()> {
        let mut trust = self.inner.trust.lock().unwrap();
        // Without the file, the peers and accounts this agent has stay.
        let Some(saved) = TrustStore::read(&profile.trust_path())? else {
            return Ok(());
        };
        // The owner's own GitHub accounts (`proofkin peers mine`) apply at once too.
        trust.own_accounts.clone_from(&saved.own_accounts);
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
