//! When each peer is usually away (#1943). An agent notes when each peer connects, and each
//! outage of a peer: from when it reports the peer gone (past the disconnect grace, so a
//! connection that drops and comes straight back is none), or, for an allowlisted peer that
//! hasn't connected [`CONNECT_GRACE`] seconds after the agent starts, from that start, to when
//! the peer connects again. It notes too when it was up itself: from when it starts to the
//! last of the notes it makes every [`BEAT`] seconds while it runs. It keeps them for
//! [`KEEP_DAYS`] days in its profile's `peer-presence.json` (see [`PresenceBook`]), with an
//! outage still going on when it stops, which goes on until the peer connects.
//!
//! From the last [`LEARN_DAYS`] days it learns the times of day each peer is usually away, in
//! this machine's time zone, such as `away 00:20–06:00 daily`: see [`usual_absences`]. Only
//! the times it was up count: a time it was down, as while it restarted, counts as neither
//! away nor present.
//!
//! With the same notes it keeps when each peer was last connected and the machine it last
//! reported (#4448), so the page can say both of a peer that is offline: see [`LastSeen`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{NaiveDate, NaiveTime, TimeZone};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

/// How many days back the usual absences are learned from.
pub const LEARN_DAYS: u64 = 14;
/// How many days of outages are kept.
const KEEP_DAYS: u64 = 21;
/// The most outages kept for one peer: the oldest go first.
const MOST_OUTAGES: usize = 2_000;
/// How often a running agent notes it is still up, in seconds. Two notes more than two of
/// these apart, as when its machine slept, end a time it was up and start another.
pub const BEAT: u64 = 300;
/// How long after an agent starts its allowlisted peers have to connect before it counts them
/// away from its start, in seconds: four of its rounds of dialing them.
pub const CONNECT_GRACE: u64 = 120;
/// The most times up kept: the oldest go first.
const MOST_UPS: usize = 2_000;
const DAY: u64 = 86_400;
/// The slots of a day the learning counts in, in seconds: ten minutes.
const SLOT: u64 = 600;
const SLOTS: usize = (DAY / SLOT) as usize;
/// A slot of the day is usually away when the peer was away for all of it on at least
/// [`MIN_DAYS`] days, and on at least [`SHARE`] percent of the days the agent watched it.
const MIN_DAYS: u32 = 3;
const SHARE: u32 = 70;
/// A usual absence lasts at least 30 minutes, and at most 20 hours: a peer away longer than
/// that every day is away, not away at times.
const SHORTEST: usize = 3;
const LONGEST: usize = 120;
/// How long the learned absences are kept before they are learned again, in seconds, unless
/// a peer connects or leaves before.
const RELEARN: u64 = 600;
const MINUTES: u32 = 24 * 60;

/// Each peer's connections and outages, by its endpoint ID, and when the agent was up to see
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceLog {
    #[serde(default)]
    pub peers: BTreeMap<String, PeerPresence>,
    /// When the agent was up, oldest first: only those times count toward when a peer is
    /// usually away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub up: Vec<Up>,
}

/// What an agent saw of one peer's connections.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPresence {
    /// When the agent first saw it, or first missed it after it started (Unix seconds): its
    /// absences are learned from then on.
    pub since: u64,
    /// The outages the agent saw end, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outages: Vec<Outage>,
    /// Since when it has been away: as the agent saw it leave, or since the agent started,
    /// as it hadn't connected [`CONNECT_GRACE`] seconds after. Kept when the agent stops, as
    /// the outage goes on until it connects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_since: Option<u64>,
    /// When it was last connected (Unix seconds): when it went away, or while it is connected,
    /// when it connected. None for a peer the agent never saw connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
    /// The ID of the machine it last reported, as [`crate::machine_link::machines_to_keep`]
    /// gives it. None until it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// What an agent keeps of a peer for when it is offline (#4448): neither for a peer it never
/// saw connect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastSeen {
    /// The ID of the machine it last reported.
    pub machine: Option<String>,
    /// When it was last connected (see [`PeerPresence::last_connected`]).
    pub connected: Option<u64>,
}

/// A time a peer was away, in Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outage {
    pub from: u64,
    pub to: u64,
}

/// A time the agent was up, in Unix seconds: from when it started to the last time it noted
/// it still was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Up {
    pub from: u64,
    pub to: u64,
}

impl PresenceLog {
    /// Peer `peer` connected at `now`, ending the outage it was in. Whether what is saved
    /// changed.
    pub fn connected(&mut self, peer: &str, now: u64) -> bool {
        let (presence, _) = self.entry(peer, now);
        presence.last_connected = Some(now);
        if let Some(from) = presence.away_since.take() {
            if now > from {
                presence.outages.push(Outage { from, to: now });
            }
            presence.prune(now);
        }
        true
    }

    /// Peer `peer` was reported gone at `now`. Whether what is saved changed.
    pub fn disconnected(&mut self, peer: &str, now: u64) -> bool {
        let (presence, _) = self.entry(peer, now);
        presence.away_since = Some(now);
        presence.last_connected = Some(now);
        true
    }

    /// Peer `peer` last reported machine `machine`. Whether what is saved changed: a peer that
    /// never connected keeps none.
    fn reported(&mut self, peer: &str, machine: String) -> bool {
        match self.peers.get_mut(peer) {
            Some(presence) if presence.machine.as_ref() != Some(&machine) => {
                presence.machine = Some(machine);
                true
            }
            _ => false,
        }
    }

    /// Fills in when each peer was last connected in a log an earlier release saved without
    /// it, as far as the log says: when its last outage ended, or when it went away, unless it
    /// only counts as away from a start of the agent (see [`Self::missing`]). A peer the log
    /// never saw connect gets none.
    fn fill_last_connected(&mut self) {
        let up = &self.up;
        for presence in self.peers.values_mut() {
            if presence.last_connected.is_some() {
                continue;
            }
            let seen = match presence.away_since {
                None => Some(presence.since),
                Some(at) => {
                    let watched = up.first().is_some_and(|first| first.from < at);
                    (watched && up.iter().all(|up| up.from != at)).then_some(at)
                }
            };
            presence.last_connected = presence.outages.last().map(|outage| outage.to).max(seen);
        }
    }

    /// Peer `peer`, allowlisted, hadn't connected [`CONNECT_GRACE`] seconds after the agent
    /// started at `start`: it has been away since then, unless it was away already, as the
    /// agent saw it leave before it stopped. Whether what is saved changed.
    pub fn missing(&mut self, peer: &str, start: u64) -> bool {
        let (presence, new) = self.entry(peer, start);
        if presence.away_since.is_some() {
            return new;
        }
        presence.away_since = Some(start);
        true
    }

    /// The agent started at `now`: a time it is up starts. The peers connected when it stopped
    /// were so until about its last note that it was up.
    pub fn started(&mut self, now: u64) {
        let stopped = self.up.last().map(|up| up.to);
        for presence in self.peers.values_mut() {
            if presence.away_since.is_none() {
                presence.last_connected = presence.last_connected.max(stopped);
            }
        }
        self.up.push(Up { from: now, to: now });
        self.prune_up(now);
    }

    /// The agent is still up at `now`, as it notes every [`BEAT`] seconds: the time it is up
    /// goes on to `now`, unless its last note was more than two beats ago, as when its machine
    /// slept, which starts another.
    pub fn beat(&mut self, now: u64) {
        match self.up.last_mut() {
            Some(up) if now.saturating_sub(up.to) <= 2 * BEAT => up.to = up.to.max(now),
            _ => self.up.push(Up { from: now, to: now }),
        }
        self.prune_up(now);
    }

    /// Leaves out the times up that ended more than [`KEEP_DAYS`] days before `now`, and the
    /// oldest past [`MOST_UPS`].
    fn prune_up(&mut self, now: u64) {
        let kept = now.saturating_sub(KEEP_DAYS * DAY);
        self.up.retain(|up| up.to > kept);
        let over = self.up.len().saturating_sub(MOST_UPS);
        self.up.drain(..over);
    }

    fn entry(&mut self, peer: &str, now: u64) -> (&mut PeerPresence, bool) {
        let new = !self.peers.contains_key(peer);
        let presence = self
            .peers
            .entry(peer.to_owned())
            .or_insert_with(|| PeerPresence {
                since: now,
                ..PeerPresence::default()
            });
        (presence, new)
    }
}

impl PeerPresence {
    /// Leaves out outages that ended more than [`KEEP_DAYS`] days before `now`, and the
    /// oldest past [`MOST_OUTAGES`].
    fn prune(&mut self, now: u64) {
        let kept = now.saturating_sub(KEEP_DAYS * DAY);
        self.outages.retain(|outage| outage.to > kept);
        let over = self.outages.len().saturating_sub(MOST_OUTAGES);
        self.outages.drain(..over);
    }
}

/// A time of day a peer is usually away, as [`usual_absences`] learned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UsualAbsence {
    /// When it usually starts and ends, in minutes after midnight in the time zone it was
    /// learned in: one past midnight ends earlier than it starts.
    pub start_minute: u32,
    pub end_minute: u32,
    /// On how many of the days the agent watched the peer it was away then, and of how many.
    pub days: u32,
    pub of: u32,
}

impl UsualAbsence {
    /// Its times, as in `00:20–06:00`.
    pub fn window(&self) -> String {
        format!("{}–{}", clock(self.start_minute), clock(self.end_minute))
    }

    /// In words, as the Peers pane and a step's card say it: `away 00:20–06:00 daily`.
    pub fn text(&self) -> String {
        format!("away {} daily", self.window())
    }

    /// How long it lasts, in minutes.
    pub(crate) fn minutes(&self) -> u32 {
        (self.end_minute + MINUTES - self.start_minute) % MINUTES
    }

    /// Its next start and end as of `now` (Unix seconds) in `tz`: the one going on, if it
    /// is, else the next.
    pub fn next<Tz: TimeZone>(&self, now: u64, tz: &Tz) -> Option<(u64, u64)> {
        let length = u64::from(self.minutes()) * 60;
        if length == 0 {
            return None;
        }
        let today = local_date(now, tz)?;
        [today.pred_opt(), Some(today), today.succ_opt()]
            .into_iter()
            .flatten()
            .filter_map(|day| local_at(day, u64::from(self.start_minute) * 60, tz))
            .map(|start| (start, start + length))
            .find(|(_, end)| *end > now)
    }

    /// What the Peers pane shows of it as of `now` (Unix seconds) in `tz`: its times, in
    /// words, and its next start and end in Unix milliseconds.
    pub fn shown<Tz: TimeZone>(&self, now: u64, tz: &Tz) -> serde_json::Value {
        let next = self.next(now, tz);
        serde_json::json!({
            "start_minute": self.start_minute,
            "end_minute": self.end_minute,
            "days": self.days,
            "of": self.of,
            "text": self.text(),
            "next_start_ms": next.map(|(start, _)| start * 1000),
            "next_end_ms": next.map(|(_, end)| end * 1000),
        })
    }
}

/// `minute` after midnight as `HH:MM`.
fn clock(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60 % 24, minute % 60)
}

fn local_date<Tz: TimeZone>(at: u64, tz: &Tz) -> Option<NaiveDate> {
    let at = i64::try_from(at).ok()?;
    Some(tz.timestamp_opt(at, 0).single()?.date_naive())
}

/// When `seconds` after midnight on `day` in `tz` is, in Unix seconds; None for a time a
/// clock change skips.
fn local_at<Tz: TimeZone>(day: NaiveDate, seconds: u64, tz: &Tz) -> Option<u64> {
    let time = NaiveTime::from_num_seconds_from_midnight_opt(u32::try_from(seconds).ok()?, 0)?;
    let at = tz.from_local_datetime(&day.and_time(time)).earliest()?;
    u64::try_from(at.timestamp()).ok()
}

/// The times of day `presence`'s peer is usually away, as of `now` (Unix seconds), in `tz`'s
/// times of day: learned from what the agent saw of it in the last [`LEARN_DAYS`] days, while
/// it was `up`. Each ten minutes of the day count as away where the peer was away for all of
/// them on at least three days and on at least 70% of the days the agent watched it then, up
/// all through them: ten minutes the agent was down for count as neither away nor present. A
/// run of them from 30 minutes to 20 hours long is a usual absence; it starts and ends when
/// the outages that cover its first and last ten minutes typically (the median) started and
/// ended. The learning follows the peer's history: what it did more than [`LEARN_DAYS`] days
/// ago no longer counts.
pub fn usual_absences<Tz: TimeZone>(
    presence: &PeerPresence,
    up: &[Up],
    now: u64,
    tz: &Tz,
) -> Vec<UsualAbsence> {
    let start = presence.since.max(now.saturating_sub(LEARN_DAYS * DAY));
    let (Some(first), Some(last)) = (local_date(start, tz), local_date(now, tz)) else {
        return Vec::new();
    };
    let mut outages: Vec<Outage> = presence
        .outages
        .iter()
        .filter(|outage| outage.to > start)
        .copied()
        .collect();
    if let Some(from) = presence.away_since.filter(|from| *from < now) {
        outages.push(Outage { from, to: now });
    }
    let days: Vec<NaiveDate> = first.iter_days().take_while(|day| *day <= last).collect();
    // The outage that covers slot `slot` of `day` all through, if the agent watched it then:
    // it was up all through it.
    let covering = |day: NaiveDate, slot: usize| -> Option<(u64, Option<&Outage>)> {
        let at = local_at(day, slot as u64 * SLOT, tz)?;
        if at < start || at + SLOT > now || !up.iter().any(|up| up.from <= at && up.to >= at + SLOT)
        {
            return None;
        }
        let outage = outages
            .iter()
            .find(|outage| outage.from <= at && outage.to >= at + SLOT);
        Some((at, outage))
    };
    let mut watched = [0u32; SLOTS];
    let mut away = [0u32; SLOTS];
    for &day in &days {
        for slot in 0..SLOTS {
            if let Some((_, outage)) = covering(day, slot) {
                watched[slot] += 1;
                away[slot] += u32::from(outage.is_some());
            }
        }
    }
    let usual: Vec<bool> = (0..SLOTS)
        .map(|slot| away[slot] >= MIN_DAYS && away[slot] * 100 >= watched[slot] * SHARE)
        .collect();
    // Away all day, every day, it has no usual absence.
    let Some(gap) = usual.iter().position(|usual| !usual) else {
        return Vec::new();
    };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut run: Option<(usize, usize)> = None;
    for step in 1..=SLOTS {
        let slot = (gap + step) % SLOTS;
        match (&mut run, usual[slot]) {
            (Some((_, length)), true) => *length += 1,
            (None, true) => run = Some((slot, 1)),
            (_, false) => runs.extend(run.take()),
        }
    }
    let minutes = |seconds: u64| ((seconds + 30) / 60) as u32;
    runs.into_iter()
        .filter(|(_, length)| (SHORTEST..=LONGEST).contains(length))
        .map(|(first, length)| {
            let last = (first + length - 1) % SLOTS;
            // How long before its first slot the outages covering it started, and how long
            // after its last one they ended: within a slot, as the slots on either side
            // weren't usually away.
            let mut early = Vec::new();
            let mut late = Vec::new();
            for &day in &days {
                if let Some((at, Some(outage))) = covering(day, first) {
                    early.push((at - outage.from).min(SLOT - 1));
                }
                if let Some((at, Some(outage))) = covering(day, last) {
                    late.push((outage.to - at - SLOT).min(SLOT - 1));
                }
            }
            let slots = (0..length).map(|n| (first + n) % SLOTS);
            let start_minute = first as u32 * 10 + MINUTES - minutes(median(&mut early));
            let end_minute = (last as u32 + 1) * 10 + minutes(median(&mut late));
            UsualAbsence {
                start_minute: start_minute % MINUTES,
                end_minute: end_minute % MINUTES,
                days: slots.clone().map(|slot| away[slot]).min().unwrap_or(0),
                of: slots.map(|slot| watched[slot]).max().unwrap_or(0),
            }
        })
        .collect()
}

fn median(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

/// An agent's [`PresenceLog`], kept in its profile's `peer-presence.json`, and the usual
/// absences it learns from it.
#[derive(Debug, Default)]
pub struct PresenceBook {
    path: Option<PathBuf>,
    book: Mutex<Book>,
    /// The version last saved: a later save of an earlier version is skipped.
    written: Mutex<u64>,
    /// Held while the peers' machines are read and noted (see [`Self::note_machines`]).
    reading: Mutex<()>,
    learned: Mutex<Option<Learned>>,
}

#[derive(Debug, Default)]
struct Book {
    log: PresenceLog,
    /// Counts the changes, saved or not.
    version: u64,
}

#[derive(Debug)]
struct Learned {
    version: u64,
    at: u64,
    by_peer: BTreeMap<String, Vec<UsualAbsence>>,
}

impl PresenceBook {
    /// The book saved at `path`; none without a path. One that can't be read starts empty,
    /// and says why.
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut log: PresenceLog = path
            .as_deref()
            .and_then(|path| match std::fs::read(path) {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|error| eprintln!("could not read {}: {error}", path.display()))
                    .ok(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    eprintln!("could not read {}: {error}", path.display());
                    None
                }
            })
            .unwrap_or_default();
        log.fill_last_connected();
        Self {
            path,
            book: Mutex::new(Book { log, version: 0 }),
            ..Self::default()
        }
    }

    /// Notes that peer `id` connected (`connected`) or was reported gone, now.
    pub fn note(self: &Arc<Self>, id: &str, connected: bool) {
        self.note_at(id, connected, crate::runs::unix_now());
    }

    fn note_at(self: &Arc<Self>, id: &str, connected: bool, now: u64) {
        self.change(|log| {
            if connected {
                log.connected(id, now)
            } else {
                log.disconnected(id, now)
            }
        });
    }

    /// Notes that the agent starts now (see [`PresenceLog::started`]), and says when.
    pub fn start(self: &Arc<Self>) -> u64 {
        let now = crate::runs::unix_now();
        self.change(|log| {
            log.started(now);
            true
        });
        now
    }

    /// Notes that the agent is still up now (see [`PresenceLog::beat`]).
    pub fn beat(self: &Arc<Self>) {
        let now = crate::runs::unix_now();
        self.change(|log| {
            log.beat(now);
            true
        });
    }

    /// Notes that allowlisted peers `ids` hadn't connected [`CONNECT_GRACE`] seconds after the
    /// agent started at `start` (see [`PresenceLog::missing`]).
    pub fn missing(self: &Arc<Self>, ids: &[String], start: u64) {
        self.change(|log| {
            let mut changed = false;
            for id in ids {
                changed |= log.missing(id, start);
            }
            changed
        });
    }

    /// Notes the machine each peer `read` gives is on, given those kept so far by endpoint ID,
    /// and returns the peers whose machine changed. Saves the book only if one did. One reading
    /// at a time, so an earlier one never replaces a later one.
    pub(crate) fn note_machines(
        self: &Arc<Self>,
        read: impl FnOnce(&BTreeMap<String, String>) -> Vec<(EndpointId, String)>,
    ) -> Vec<EndpointId> {
        let _reading = self.reading.lock().unwrap();
        let kept: BTreeMap<String, String> = {
            let book = self.book.lock().unwrap();
            book.log
                .peers
                .iter()
                .filter_map(|(id, presence)| Some((id.clone(), presence.machine.clone()?)))
                .collect()
        };
        let machines = read(&kept);
        let mut moved = Vec::new();
        self.change(|log| {
            for (id, machine) in machines {
                if log.reported(&id.to_string(), machine) {
                    moved.push(id);
                }
            }
            !moved.is_empty()
        });
        moved
    }

    /// Changes the book with `change`, which says whether what is saved changed, and saves it
    /// then.
    fn change(self: &Arc<Self>, change: impl FnOnce(&mut PresenceLog) -> bool) {
        let changed = {
            let mut book = self.book.lock().unwrap();
            let changed = change(&mut book.log);
            book.version += u64::from(changed);
            changed
        };
        if changed && self.path.is_some() {
            let book = self.clone();
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => {
                    runtime.spawn_blocking(move || book.save());
                }
                Err(_) => book.save(),
            }
        }
    }

    /// Saves the book as it is now, unless a newer version is saved already.
    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let mut written = self.written.lock().unwrap();
        let (version, bytes) = {
            let book = self.book.lock().unwrap();
            (book.version, serde_json::to_vec_pretty(&book.log))
        };
        if version <= *written {
            return;
        }
        let saved = bytes
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::store::write_atomic(path, &bytes));
        match saved {
            Ok(()) => *written = version,
            Err(error) => eprintln!("could not save when peers were away: {error:#}"),
        }
    }

    /// Since when peer `id` has been away (Unix seconds), if it is (see
    /// [`PeerPresence::away_since`]).
    pub(crate) fn away_since(&self, id: &str) -> Option<u64> {
        let book = self.book.lock().unwrap();
        book.log.peers.get(id)?.away_since
    }

    /// The machine peer `id` last reported and when it was last connected.
    pub(crate) fn last_seen(&self, id: &str) -> LastSeen {
        let book = self.book.lock().unwrap();
        book.log
            .peers
            .get(id)
            .map(|presence| LastSeen {
                machine: presence.machine.clone(),
                connected: presence.last_connected,
            })
            .unwrap_or_default()
    }

    /// The times each peer is usually away (see [`usual_absences`]), by endpoint ID, in this
    /// machine's time zone: peers with none are left out.
    pub fn usual(&self) -> BTreeMap<String, Vec<UsualAbsence>> {
        let now = crate::runs::unix_now();
        let version = self.book.lock().unwrap().version;
        let mut learned = self.learned.lock().unwrap();
        if let Some(learned) = learned
            .as_ref()
            .filter(|learned| learned.version == version && now < learned.at + RELEARN)
        {
            return learned.by_peer.clone();
        }
        let mut log = self.book.lock().unwrap().log.clone();
        // The agent is up now, as it asks: the time it is up goes on to now.
        log.beat(now);
        let by_peer: BTreeMap<String, Vec<UsualAbsence>> = log
            .peers
            .iter()
            .map(|(id, presence)| {
                let absences = usual_absences(presence, &log.up, now, &chrono::Local);
                (id.clone(), absences)
            })
            .filter(|(_, absences)| !absences.is_empty())
            .collect();
        *learned = Some(Learned {
            version,
            at: now,
            by_peer: by_peer.clone(),
        });
        by_peer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    /// 00:00 UTC on 1 December 2026, a Tuesday.
    const MIDNIGHT: u64 = 1_796_083_200;
    const HOUR: u64 = 3_600;
    const MINUTE: u64 = 60;
    /// The agent up all through the times these tests watch.
    const ALL_ALONG: [Up; 1] = [Up {
        from: MIDNIGHT - DAY,
        to: MIDNIGHT + 30 * DAY,
    }];

    /// `w1` away each night from `start` to `end` (seconds after midnight, UTC) for `nights`
    /// nights from night `from`, each night's start up to two minutes early or late.
    fn nights(log: &mut PresenceLog, from: u64, nights: u64, start: u64, end: u64) {
        let jitter: [i64; 7] = [0, 120, 0, -120, 60, 0, -60];
        for night in from..from + nights {
            let day = MIDNIGHT + night * DAY;
            let left = (day + start).saturating_add_signed(jitter[(night % 7) as usize]);
            log.disconnected("w1", left);
            log.connected("w1", day + end);
        }
    }

    /// The agent up from `from` until `to`, noting it every beat.
    fn was_up(log: &mut PresenceLog, from: u64, to: u64) {
        log.started(from);
        let mut at = from;
        while at < to {
            at = (at + BEAT).min(to);
            log.beat(at);
        }
    }

    /// `log` as the agent reads it from its file when it starts again.
    fn restarted(log: &PresenceLog) -> PresenceLog {
        serde_json::from_slice(&serde_json::to_vec(log).unwrap()).unwrap()
    }

    fn absence(start_minute: u32, end_minute: u32, days: u32, of: u32) -> UsualAbsence {
        UsualAbsence {
            start_minute,
            end_minute,
            days,
            of,
        }
    }

    /// Issue #1943: a peer away every night from about 00:20 to 06:00 is learned to be away
    /// 00:20–06:00 daily, in the time zone it is learned in; a day it left in the afternoon,
    /// and one it was off for longer, don't change it. The learning follows its history: once
    /// it sleeps at other times for two weeks, those are its usual times.
    #[test]
    fn a_peers_usual_absence_is_learned_from_its_outages_and_follows_its_history() {
        let mut log = PresenceLog::default();
        assert!(log.connected("w1", MIDNIGHT - HOUR), "a new peer is saved");
        assert!(log.connected("w1", MIDNIGHT - HOUR / 2), "its time is kept");
        assert_eq!(log.peers["w1"].since, MIDNIGHT - HOUR);
        assert!(log.peers["w1"].outages.is_empty(), "it was never away");
        nights(&mut log, 0, 7, 20 * MINUTE, 6 * HOUR);
        // An afternoon away once, and a night it was off until 09:00.
        log.disconnected("w1", MIDNIGHT + 2 * DAY + 14 * HOUR);
        log.connected("w1", MIDNIGHT + 2 * DAY + 16 * HOUR);
        log.disconnected("w1", MIDNIGHT + 7 * DAY + 20 * MINUTE);
        log.connected("w1", MIDNIGHT + 7 * DAY + 9 * HOUR);
        let now = MIDNIGHT + 7 * DAY + 12 * HOUR;
        let presence = &log.peers["w1"];
        let learned = usual_absences(presence, &ALL_ALONG, now, &Utc);
        // Gone by 00:20 on six of the eight nights, and away until 06:00 on all of them.
        assert_eq!(learned, vec![absence(20, 6 * 60, 6, 8)]);
        assert_eq!(learned[0].text(), "away 00:20–06:00 daily");
        let east = FixedOffset::east_opt(3600).unwrap();
        assert_eq!(
            usual_absences(presence, &ALL_ALONG, now, &east),
            vec![absence(80, 7 * 60, 6, 8)],
            "in its time zone"
        );
        // Next due tonight; while it goes on, the one going on.
        let tonight = MIDNIGHT + 8 * DAY;
        assert_eq!(
            learned[0].next(now, &Utc),
            Some((tonight + 20 * MINUTE, tonight + 6 * HOUR))
        );
        assert_eq!(
            learned[0].next(tonight + HOUR, &Utc),
            Some((tonight + 20 * MINUTE, tonight + 6 * HOUR))
        );

        // Two weeks of nights from 01:30 to 07:00: the earlier nights no longer count.
        nights(&mut log, 8, 14, 90 * MINUTE, 7 * HOUR);
        let later = MIDNIGHT + 21 * DAY + 12 * HOUR;
        let learned = usual_absences(&log.peers["w1"], &ALL_ALONG, later, &Utc);
        assert_eq!(learned, vec![absence(90, 7 * 60, 10, 14)]);
        assert_eq!(learned[0].text(), "away 01:30–07:00 daily");
    }

    /// Away on too few days, too seldom of the days watched, or too briefly, a peer has no
    /// usual absence; one going on now counts as an outage up to now.
    #[test]
    fn a_rare_or_short_absence_is_not_usual() {
        let mut log = PresenceLog::default();
        log.connected("w1", MIDNIGHT - HOUR);
        nights(&mut log, 0, 2, 20 * MINUTE, 6 * HOUR);
        let now = MIDNIGHT + 2 * DAY + 12 * HOUR;
        let learned =
            |log: &PresenceLog, now| usual_absences(&log.peers["w1"], &ALL_ALONG, now, &Utc);
        assert_eq!(learned(&log, now), vec![]);
        // Away the third night, and still away: three of three, until 06:00 as the others.
        log.disconnected("w1", MIDNIGHT + 2 * DAY + 20 * MINUTE);
        assert_eq!(learned(&log, now), vec![absence(20, 6 * 60, 3, 3)]);
        // Three nights of ten minutes each are too short.
        let mut short = PresenceLog::default();
        short.connected("w1", MIDNIGHT - HOUR);
        nights(&mut short, 0, 5, 20 * MINUTE, 40 * MINUTE);
        assert_eq!(learned(&short, now + 3 * DAY), vec![]);
        // Three nights of ten: under 70% of the days watched.
        let mut seldom = PresenceLog::default();
        seldom.connected("w1", MIDNIGHT - HOUR);
        for night in [0, 4, 8] {
            seldom.disconnected("w1", MIDNIGHT + night * DAY + 20 * MINUTE);
            seldom.connected("w1", MIDNIGHT + night * DAY + 6 * HOUR);
        }
        let later = MIDNIGHT + 9 * DAY + 12 * HOUR;
        assert_eq!(learned(&seldom, later), vec![]);
    }

    /// Issue #1943: a peer away every night from 00:20 to 06:00 is still learned away then when
    /// the agent restarts during 3 of its 7 nights. An outage going on when the agent stops
    /// goes on once it starts again, and a peer that isn't connected [`CONNECT_GRACE`] seconds
    /// after it starts is away from then. The time it was down counts as neither away nor
    /// present: each ten minutes of the absence count on the 6 nights it was up then, not 7.
    #[test]
    fn a_peer_away_every_night_is_learned_though_the_agent_restarts_during_3_of_7_nights() {
        let night = |n: u64| MIDNIGHT + n * DAY;
        let (left, back) = (20 * MINUTE, 6 * HOUR);
        let mut log = PresenceLog::default();
        // Up from 23:00 before the first night, but down on night 1 from 00:00 to 02:00, on
        // night 3 from 02:00 to 04:00, and on night 5 from 04:00 to 07:00.
        for (from, to) in [
            (night(0) - HOUR, night(1)),
            (night(1) + 2 * HOUR, night(3) + 2 * HOUR),
            (night(3) + 4 * HOUR, night(5) + 4 * HOUR),
            (night(5) + 7 * HOUR, night(6) + 12 * HOUR),
        ] {
            was_up(&mut log, from, to);
        }
        log.connected("w1", night(0) - HOUR);
        for n in 0..7 {
            let day = night(n);
            match n {
                // It didn't see w1 leave, and w1 isn't connected after it starts.
                1 => {
                    log = restarted(&log);
                    assert!(log.missing("w1", day + 2 * HOUR));
                }
                // It saw w1 leave, and w1 is still away after it starts.
                3 => {
                    log.disconnected("w1", day + left);
                    log = restarted(&log);
                    assert!(!log.missing("w1", day + 4 * HOUR), "away already");
                }
                // It saw w1 leave; w1, back meanwhile, connects as it starts.
                5 => {
                    log.disconnected("w1", day + left);
                    log = restarted(&log);
                    log.connected("w1", day + 7 * HOUR + 30);
                    continue;
                }
                _ => {
                    log.disconnected("w1", day + left);
                }
            }
            log.connected("w1", day + back);
        }
        let now = night(6) + 12 * HOUR;
        assert_eq!(
            usual_absences(&log.peers["w1"], &log.up, now, &Utc),
            vec![absence(20, 6 * 60, 6, 6)]
        );
    }

    /// The book saves in its file each peer's outages, one still going on when the agent
    /// stops, and when the agent was up, and reads them again. A time up ends at the agent's
    /// last note that it still is; a note more than two beats after the last, as when its
    /// machine slept, starts another.
    #[test]
    fn the_book_keeps_outages_one_still_going_on_and_when_the_agent_was_up_in_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-presence.json");
        let book = Arc::new(PresenceBook::open(Some(path.clone())));
        book.note_at("w1", true, MIDNIGHT);
        book.note_at("w1", false, MIDNIGHT + HOUR);
        book.note_at("w1", true, MIDNIGHT + 2 * HOUR);
        book.note_at("w1", false, MIDNIGHT + 3 * HOUR);
        let woke = MIDNIGHT + 3 * HOUR + 3 * BEAT;
        book.change(|log| {
            was_up(log, MIDNIGHT, MIDNIGHT + 3 * HOUR);
            log.beat(woke);
            true
        });
        let saved = PresenceBook::open(Some(path));
        let log = saved.book.lock().unwrap().log.clone();
        let w1 = &log.peers["w1"];
        assert_eq!(w1.since, MIDNIGHT);
        assert_eq!(
            w1.outages,
            vec![Outage {
                from: MIDNIGHT + HOUR,
                to: MIDNIGHT + 2 * HOUR
            }]
        );
        assert_eq!(w1.away_since, Some(MIDNIGHT + 3 * HOUR));
        assert_eq!(
            log.up,
            vec![
                Up {
                    from: MIDNIGHT,
                    to: MIDNIGHT + 3 * HOUR
                },
                Up {
                    from: woke,
                    to: woke
                }
            ]
        );
    }

    /// Issue #4448: a peer offline when the agent starts again keeps the machine it last
    /// reported and when it was last connected, though it counts as away from that start; one
    /// connected when the agent stopped was so until the agent's last note that it was up. A
    /// peer never seen has neither, also once it is missed. A machine reported again saves
    /// nothing.
    #[test]
    fn an_offline_peer_keeps_its_machine_and_last_connected_time_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-presence.json");
        let [left, stayed, never] = std::array::from_fn(|_| iroh::SecretKey::generate().public());
        let key = |id: EndpointId| id.to_string();
        let seen = |machine: &str, connected| LastSeen {
            machine: Some(machine.to_owned()),
            connected: Some(connected),
        };
        let book = Arc::new(PresenceBook::open(Some(path.clone())));
        for id in [left, stayed] {
            book.note_at(&key(id), true, MIDNIGHT + MINUTE);
        }
        let reports = || {
            vec![
                (left, "m1".to_owned()),
                (stayed, "m2".to_owned()),
                (never, "m3".to_owned()),
            ]
        };
        assert_eq!(book.note_machines(|_| reports()), [left, stayed]);
        assert_eq!(book.last_seen(&key(left)), seen("m1", MIDNIGHT + MINUTE));
        std::fs::remove_file(&path).unwrap();
        let again = book.note_machines(|kept| {
            assert_eq!(kept[&key(left)], "m1");
            reports()
        });
        assert!(again.is_empty(), "{again:?}");
        assert!(!path.exists(), "the same machines again save nothing");
        book.note_at(&key(left), false, MIDNIGHT + HOUR);
        book.change(|log| {
            was_up(log, MIDNIGHT, MIDNIGHT + 2 * HOUR);
            true
        });

        let restart = MIDNIGHT + 9 * HOUR;
        let book = Arc::new(PresenceBook::open(Some(path)));
        book.change(|log| {
            log.started(restart);
            true
        });
        book.missing(&[left, stayed, never].map(key), restart);
        assert_eq!(book.last_seen(&key(left)), seen("m1", MIDNIGHT + HOUR));
        assert_eq!(
            book.last_seen(&key(stayed)),
            seen("m2", MIDNIGHT + 2 * HOUR)
        );
        assert_eq!(book.away_since(&key(stayed)), Some(restart));
        assert_eq!(book.last_seen(&key(never)), LastSeen::default());
        assert_eq!(book.away_since(&key(never)), Some(restart));
    }

    /// Issue #4448: a file an earlier release saved, with neither value, still loads with its
    /// outages. When each peer was last connected is read from them where they say it: when it
    /// went away, or connected last. One only missed since a start of the agent, and never
    /// connected, has none; nor does any have a machine.
    #[test]
    fn a_file_of_an_earlier_release_loads_and_says_when_its_peers_were_last_connected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-presence.json");
        let start = MIDNIGHT + 9 * HOUR;
        let night = serde_json::json!([{ "from": MIDNIGHT + HOUR, "to": MIDNIGHT + 6 * HOUR }]);
        let old = serde_json::json!({
            "peers": {
                "left": { "since": MIDNIGHT, "outages": night, "away_since": start + HOUR },
                "missed": { "since": MIDNIGHT, "outages": night, "away_since": start },
                "never": { "since": start, "away_since": start },
                "here": { "since": MIDNIGHT },
            },
            "up": [
                { "from": MIDNIGHT, "to": MIDNIGHT + 8 * HOUR },
                { "from": start, "to": start + 2 * HOUR },
            ],
        });
        std::fs::write(&path, old.to_string()).unwrap();
        let book = Arc::new(PresenceBook::open(Some(path)));
        book.change(|log| {
            log.started(start + DAY);
            true
        });
        for (peer, connected) in [
            ("left", Some(start + HOUR)),
            ("missed", Some(MIDNIGHT + 6 * HOUR)),
            ("never", None),
            ("here", Some(start + 2 * HOUR)),
            ("unknown", None),
        ] {
            let seen = book.last_seen(peer);
            assert_eq!((seen.machine, seen.connected), (None, connected), "{peer}");
        }
        let left = book.book.lock().unwrap().log.peers["left"].clone();
        assert_eq!(left.outages.len(), 1);
        assert_eq!(left.away_since, Some(start + HOUR));
    }
}
