//! When each peer is usually away (#1943). An agent notes when each peer connects, and each
//! outage of a peer it sees from start to end: from when it reports the peer gone (past the
//! disconnect grace, so a connection that drops and comes straight back is none) to when the
//! peer connects again. It keeps them for [`KEEP_DAYS`] days in its profile's
//! `peer-presence.json` (see [`PresenceBook`]). An outage that was still going on when the
//! agent stopped is left out: how long it lasted isn't known.
//!
//! From the last [`LEARN_DAYS`] days it learns the times of day each peer is usually away, in
//! this machine's time zone, such as `away 00:20–06:00 daily`: see [`usual_absences`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

/// How many days back the usual absences are learned from.
pub const LEARN_DAYS: u64 = 14;
/// How many days of outages are kept.
const KEEP_DAYS: u64 = 21;
/// The most outages kept for one peer: the oldest go first.
const MOST_OUTAGES: usize = 2_000;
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

/// Each peer's connections and outages, by its endpoint ID.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceLog {
    #[serde(default)]
    pub peers: BTreeMap<String, PeerPresence>,
}

/// What an agent saw of one peer's connections.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPresence {
    /// When the agent first saw it (Unix seconds): its absences are learned from then on.
    pub since: u64,
    /// The outages the agent saw from start to end, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outages: Vec<Outage>,
    /// Since when it has been away, as the agent saw it leave. Not saved: once the agent
    /// stops, how long it stays away isn't known.
    #[serde(skip)]
    pub away_since: Option<u64>,
}

/// A time a peer was away, in Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outage {
    pub from: u64,
    pub to: u64,
}

impl PresenceLog {
    /// Peer `peer` connected at `now`, ending the outage it was in. Whether what is saved
    /// changed.
    pub fn connected(&mut self, peer: &str, now: u64) -> bool {
        let (presence, new) = self.entry(peer, now);
        let Some(from) = presence.away_since.take() else {
            return new;
        };
        if now > from {
            presence.outages.push(Outage { from, to: now });
        }
        presence.prune(now);
        true
    }

    /// Peer `peer` was reported gone at `now`. Whether what is saved changed.
    pub fn disconnected(&mut self, peer: &str, now: u64) -> bool {
        let (presence, new) = self.entry(peer, now);
        presence.away_since = Some(now);
        new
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
    fn minutes(&self) -> u32 {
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
/// times of day: learned from what the agent saw of it in the last [`LEARN_DAYS`] days. Each
/// ten minutes of the day count as away where the peer was away for all of them on at least
/// three days and on at least 70% of the days the agent watched it then. A run of them from
/// 30 minutes to 20 hours long is a usual absence; it starts and ends when the outages that
/// cover its first and last ten minutes typically (the median) started and ended. The
/// learning follows the peer's history: what it did more than [`LEARN_DAYS`] days ago no
/// longer counts.
pub fn usual_absences<Tz: TimeZone>(
    presence: &PeerPresence,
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
    // The outage that covers slot `slot` of `day` all through, if the agent watched it then.
    let covering = |day: NaiveDate, slot: usize| -> Option<(u64, Option<&Outage>)> {
        let at = local_at(day, slot as u64 * SLOT, tz)?;
        if at < start || at + SLOT > now {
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
        let log = path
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
        let changed = {
            let mut book = self.book.lock().unwrap();
            book.version += 1;
            if connected {
                book.log.connected(id, now)
            } else {
                book.log.disconnected(id, now)
            }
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
        let log = self.book.lock().unwrap().log.clone();
        let by_peer: BTreeMap<String, Vec<UsualAbsence>> = log
            .peers
            .iter()
            .map(|(id, presence)| (id.clone(), usual_absences(presence, now, &chrono::Local)))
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
        assert!(!log.connected("w1", MIDNIGHT - HOUR / 2), "nothing new");
        nights(&mut log, 0, 7, 20 * MINUTE, 6 * HOUR);
        // An afternoon away once, and a night it was off until 09:00.
        log.disconnected("w1", MIDNIGHT + 2 * DAY + 14 * HOUR);
        log.connected("w1", MIDNIGHT + 2 * DAY + 16 * HOUR);
        log.disconnected("w1", MIDNIGHT + 7 * DAY + 20 * MINUTE);
        log.connected("w1", MIDNIGHT + 7 * DAY + 9 * HOUR);
        let now = MIDNIGHT + 7 * DAY + 12 * HOUR;
        let presence = &log.peers["w1"];
        let learned = usual_absences(presence, now, &Utc);
        // Gone by 00:20 on six of the eight nights, and away until 06:00 on all of them.
        assert_eq!(learned, vec![absence(20, 6 * 60, 6, 8)]);
        assert_eq!(learned[0].text(), "away 00:20–06:00 daily");
        let east = FixedOffset::east_opt(3600).unwrap();
        assert_eq!(
            usual_absences(presence, now, &east),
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
        let learned = usual_absences(&log.peers["w1"], later, &Utc);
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
        assert_eq!(usual_absences(&log.peers["w1"], now, &Utc), vec![]);
        // Away the third night, and still away: three of three, until 06:00 as the others.
        log.disconnected("w1", MIDNIGHT + 2 * DAY + 20 * MINUTE);
        assert_eq!(
            usual_absences(&log.peers["w1"], now, &Utc),
            vec![absence(20, 6 * 60, 3, 3)]
        );
        // Three nights of ten minutes each are too short.
        let mut short = PresenceLog::default();
        short.connected("w1", MIDNIGHT - HOUR);
        nights(&mut short, 0, 5, 20 * MINUTE, 40 * MINUTE);
        assert_eq!(
            usual_absences(&short.peers["w1"], now + 3 * DAY, &Utc),
            vec![]
        );
        // Three nights of ten: under 70% of the days watched.
        let mut seldom = PresenceLog::default();
        seldom.connected("w1", MIDNIGHT - HOUR);
        for night in [0, 4, 8] {
            seldom.disconnected("w1", MIDNIGHT + night * DAY + 20 * MINUTE);
            seldom.connected("w1", MIDNIGHT + night * DAY + 6 * HOUR);
        }
        let later = MIDNIGHT + 9 * DAY + 12 * HOUR;
        assert_eq!(usual_absences(&seldom.peers["w1"], later, &Utc), vec![]);
    }

    /// The book saves each peer's outages in its file, and reads them again; an outage still
    /// going on when it stopped isn't saved, so it isn't counted.
    #[test]
    fn the_book_keeps_outages_in_its_file_but_not_one_still_going_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-presence.json");
        let book = Arc::new(PresenceBook::open(Some(path.clone())));
        book.note_at("w1", true, MIDNIGHT);
        book.note_at("w1", false, MIDNIGHT + HOUR);
        book.note_at("w1", true, MIDNIGHT + 2 * HOUR);
        book.note_at("w1", false, MIDNIGHT + 3 * HOUR);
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
        assert_eq!(w1.away_since, None);
    }
}
