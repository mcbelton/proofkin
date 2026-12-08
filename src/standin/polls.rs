//! When the Teams chat watcher (see [`super::chats`]) polls, so `proofkin standin show` and the
//! digest can say when the stand-in last ran and when it wasn't running (see docs/stand-in.md,
//! "Hosting an always-on stand-in").
//!
//! The stand-in answers only while its agent runs. [`FILE`] keeps only times and IDs: the last
//! poll, whether the agent that made it ran as the sign-in service, when the next poll is due
//! while the watcher polls, the chats and channels the polls read, by their IDs and kinds,
//! each with when it was last read (at most [`MAX_READ`]), and the gaps, each a time a poll
//! was due and none came for over [`LATE_SECS`] because the agent wasn't running, or its
//! machine was asleep or off. A gap is found when the agent polls again, or stops polling,
//! and is kept for the stand-in's retention period, at most [`MAX_GAPS`] of them, as are the
//! chats and channels read. The file stays when the stand-in is turned off or the owner comes
//! back.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::TimeZone;
use serde::{Deserialize, Serialize};

use super::StandIn;
use super::away::time_in;
use super::channels::same_id;
use super::chats::ChatKind;
use crate::profile::Profile;

/// The file in the profile's folder that keeps the poll times: times and IDs only.
pub const FILE: &str = "standin-polls.json";
/// How late a poll may come before the time it was due counts as a gap: 5 minutes, as the
/// watcher looks every 30 seconds and a poll may take a while.
pub const LATE_SECS: i64 = 5 * 60;
/// The most gaps kept; the oldest go first.
pub const MAX_GAPS: usize = 100;
/// The most chats and channels read kept; those read longest ago go first.
pub const MAX_READ: usize = 50;
/// The most gaps `show` lists, newest first.
const SHOWN_GAPS: usize = 5;
/// The most chats and channels read `show` lists, those read last first.
const SHOWN_READ: usize = 5;

/// Where `profile` keeps its poll times.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// What [`FILE`] keeps, in seconds since the Unix epoch. Never a message or a chat's name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Polls {
    /// When the watcher last polled, whether the poll succeeded or was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i64>,
    /// Whether the agent that last polled ran as the sign-in service.
    #[serde(default)]
    pub service: bool,
    /// When the next poll is due, while the watcher polls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<i64>,
    /// The chats and channels whose messages the polls read, each with when it was last read,
    /// those read last first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<Read>,
    /// The times a poll was due and none came, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
}

/// The kind of a chat or channel a poll read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    OneOnOne,
    Group,
    Meeting,
    Channel,
}

impl Place {
    /// The kind of a chat of kind `kind`.
    pub(super) fn of(kind: ChatKind) -> Self {
        match kind {
            ChatKind::OneOnOne => Self::OneOnOne,
            ChatKind::Group => Self::Group,
            ChatKind::Meeting => Self::Meeting,
            ChatKind::Channel => Self::Channel,
        }
    }

    /// The kind in words, as for a chat or channel the owner didn't name.
    fn describe(self) -> &'static str {
        match self {
            Self::OneOnOne => "a 1:1 chat",
            Self::Group => "a group chat",
            Self::Meeting => "a meeting chat",
            Self::Channel => "a channel",
        }
    }
}

/// A chat or channel whose messages a poll read, and when: its ID, for a channel its team's,
/// and its kind. Never its name, its members or a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Read {
    pub id: String,
    /// For a channel, its team's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    pub kind: Place,
    /// When it was last read.
    pub at: i64,
}

impl Read {
    /// Whether `other` is the same chat or channel: the same IDs.
    fn same(&self, other: &Read) -> bool {
        let team = |read: &Read| read.team.clone().unwrap_or_default();
        same_id(&self.id, &other.id) && same_id(&team(self), &team(other))
    }

    /// The chat or channel as the owner knows it, by what `standin` keeps: a listed chat's
    /// name, a watched channel's "Team / Channel", or a listed team's channel; else its kind,
    /// like "a 1:1 chat", as the stand-in keeps no other chat's name.
    pub fn name(&self, standin: &StandIn) -> String {
        if self.kind == Place::Channel {
            let team = self.team.as_deref().unwrap_or_default();
            let watched = standin.channels.iter().find(|channel| {
                channel
                    .team_id
                    .as_deref()
                    .is_some_and(|id| same_id(id, team))
                    && channel
                        .channel_id
                        .as_deref()
                        .is_some_and(|id| same_id(id, &self.id))
            });
            if let Some(channel) = watched {
                return channel.name();
            }
            return match standin
                .teams
                .iter()
                .find(|listed| same_id(&listed.id, team))
            {
                Some(listed) if !listed.name.is_empty() => {
                    format!("a channel of the team {}", listed.name)
                }
                _ => Place::Channel.describe().to_owned(),
            };
        }
        let listed = standin
            .chats
            .iter()
            .find(|chat| same_id(&chat.id, &self.id));
        match listed {
            Some(chat) if self.kind != Place::OneOnOne && !chat.name.is_empty() => {
                chat.name.clone()
            }
            _ => self.kind.describe().to_owned(),
        }
    }
}

/// A time a poll was due and none came: from when it was due until the agent polled again, or
/// stopped polling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub from: i64,
    pub to: i64,
}

impl Polls {
    /// The poll times at `path`, or none when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the poll times to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// Records a poll at `at` by an agent that runs as the sign-in service if `service`, with
    /// the next one due at `due`; a gap if this one came over [`LATE_SECS`] after it was due.
    /// Gaps that ended before `keep_from` are dropped.
    pub fn polled(&mut self, at: i64, due: i64, service: bool, keep_from: i64) {
        self.close(at);
        self.last = Some(at);
        self.service = service;
        self.due = Some(due);
        self.prune(keep_from);
    }

    /// Records that the watcher stopped polling at `now`, as the stand-in is off or the owner
    /// is back: a gap if a poll was overdue. Whether anything changed.
    pub fn stopped(&mut self, now: i64, keep_from: i64) -> bool {
        if self.due.is_none() {
            return false;
        }
        self.close(now);
        self.prune(keep_from);
        true
    }

    /// When the poll overdue at `now` was due: one due over [`LATE_SECS`] ago that hasn't
    /// come.
    pub fn overdue(&self, now: i64) -> Option<i64> {
        self.due.filter(|&due| now > due + LATE_SECS)
    }

    /// Records that the polls read the chats and channels `places`: each with when it was
    /// last read, those read last first, at most [`MAX_READ`].
    pub fn read_in(&mut self, places: Vec<Read>) {
        for place in places {
            self.read.retain(|old| !old.same(&place));
            self.read.push(place);
        }
        self.read.sort_by_key(|place| std::cmp::Reverse(place.at));
        self.read.truncate(MAX_READ);
    }

    fn close(&mut self, now: i64) {
        if let Some(from) = self.due.take().filter(|&due| now > due + LATE_SECS) {
            self.gaps.push(Gap { from, to: now });
        }
    }

    fn prune(&mut self, keep_from: i64) {
        self.gaps.retain(|gap| gap.to >= keep_from);
        let extra = self.gaps.len().saturating_sub(MAX_GAPS);
        self.gaps.drain(..extra);
        self.read.retain(|place| place.at >= keep_from);
    }

    /// The chats and channels the polls read and when, as `show` gives them on lines of their
    /// own after the `polls` row, with times in `tz` and names as `standin` knows them (see
    /// [`Read::name`]), those read last first; empty when there are none.
    pub fn describe_read<Tz: TimeZone>(&self, standin: &StandIn, tz: &Tz) -> String {
        if self.read.is_empty() {
            return String::new();
        }
        let mut text = "\n    read, last first:".to_owned();
        for place in self.read.iter().take(SHOWN_READ) {
            text.push_str(&format!(
                "\n      {}, {}",
                place.name(standin),
                time_in(place.at, tz)
            ));
        }
        if let Some(more) = self.read.len().checked_sub(SHOWN_READ).filter(|&n| n > 0) {
            text.push_str(&format!("\n      and {more} more"));
        }
        text
    }

    /// The `polls` row of `proofkin standin show` at `now`, with times in `tz`, while the
    /// watcher should poll if `polling`: the last poll and by what kind of agent, whether one
    /// is overdue, and the newest gaps.
    pub fn describe_at<Tz: TimeZone>(&self, now: i64, polling: bool, tz: &Tz) -> String {
        let mut text = match self.last {
            None => "none yet: the agent polls your Teams chats only while it runs, with the \
                     stand-in on and you away"
                .to_owned(),
            Some(last) => {
                let by = if self.service {
                    "by the agent running as a sign-in service"
                } else {
                    "by an agent you started yourself, not as a sign-in service"
                };
                format!("last {}, {by}", time_in(last, tz))
            }
        };
        if let Some(due) = self.overdue(now).filter(|_| polling) {
            text.push_str(&format!(
                "; none since, though one was due {}: the agent isn't running, or its machine is \
                 asleep or off",
                time_in(due, tz)
            ));
        }
        if !self.gaps.is_empty() {
            text.push_str("\n    not running when polls were due, newest first:");
        }
        for gap in self.gaps.iter().rev().take(SHOWN_GAPS) {
            text.push_str(&format!(
                "\n      {} to {} ({})",
                time_in(gap.from, tz),
                time_in(gap.to, tz),
                span(gap.to - gap.from)
            ));
        }
        if let Some(more) = self.gaps.len().checked_sub(SHOWN_GAPS).filter(|&n| n > 0) {
            text.push_str(&format!("\n      and {more} earlier"));
        }
        text
    }
}

/// `secs` in words: "12 min", "5 h 56 min" or "2 days 3 h".
pub(super) fn span(secs: i64) -> String {
    let minutes = secs / 60;
    let (days, hours) = (minutes / 1440, minutes / 60 % 24);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {} min", minutes % 60),
        (1, _) => format!("1 day {hours} h"),
        _ => format!("{days} days {hours} h"),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveDateTime};

    use super::*;

    /// "2026-12-15 09:00", in UTC, in seconds since the Unix epoch.
    fn utc(time: &str) -> i64 {
        NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M")
            .unwrap()
            .and_utc()
            .timestamp()
    }

    /// A poll overdue by less than [`LATE_SECS`] is no gap, and nothing is said of it; one
    /// overdue by more is, when the agent polls again or stops polling, and `show` says when
    /// none came, newest first, but says one is overdue only while the watcher should poll.
    /// Gaps older than the retention period, and the oldest beyond [`MAX_GAPS`], are dropped.
    #[test]
    fn a_poll_that_did_not_come_when_due_is_a_gap() {
        let tz = FixedOffset::east_opt(3_600).unwrap();
        let mut polls = Polls::default();
        let keep = utc("2026-12-01 00:00");
        let shown = polls.describe_at(utc("2026-12-15 09:00"), true, &tz);
        assert!(shown.starts_with("none yet: "), "{shown}");

        polls.polled(
            utc("2026-12-15 09:00"),
            utc("2026-12-15 09:02"),
            false,
            keep,
        );
        // Four minutes late: no gap.
        polls.polled(utc("2026-12-15 09:06"), utc("2026-12-15 09:08"), true, keep);
        assert!(polls.gaps.is_empty());
        let shown = polls.describe_at(utc("2026-12-15 09:12"), true, &tz);
        let last = "last Tue 2026-12-15 10:06, by the agent running as a sign-in service";
        assert_eq!(shown, last);

        // The machine slept from 09:08 to 15:04: show says so while it should poll.
        let overdue = format!(
            "{last}; none since, though one was due Tue 2026-12-15 10:08: the agent isn't \
             running, or its machine is asleep or off"
        );
        assert_eq!(
            polls.describe_at(utc("2026-12-15 12:00"), true, &tz),
            overdue
        );
        assert_eq!(polls.describe_at(utc("2026-12-15 12:00"), false, &tz), last);
        polls.polled(
            utc("2026-12-15 15:04"),
            utc("2026-12-15 15:19"),
            false,
            keep,
        );
        let gap = Gap {
            from: utc("2026-12-15 09:08"),
            to: utc("2026-12-15 15:04"),
        };
        assert_eq!(polls.gaps, [gap]);

        // Stopping in time is no gap; stopping late is one, and clears what was due.
        assert!(polls.stopped(utc("2026-12-15 15:20"), keep));
        assert_eq!((polls.due, polls.gaps.len()), (None, 1));
        assert!(!polls.stopped(utc("2026-12-15 18:00"), keep));
        polls.polled(
            utc("2026-12-16 08:00"),
            utc("2026-12-16 08:02"),
            false,
            keep,
        );
        assert!(polls.stopped(utc("2026-12-18 11:00"), keep));
        assert_eq!(polls.gaps.len(), 2);
        let shown = polls.describe_at(utc("2026-12-18 11:00"), true, &tz);
        let expected = "last Wed 2026-12-16 09:00, by an agent you started yourself, not as a \
                        sign-in service\n    not running when polls were due, newest first:\n      \
                        Wed 2026-12-16 09:02 to Fri 2026-12-18 12:00 (2 days 2 h)\n      \
                        Tue 2026-12-15 10:08 to Tue 2026-12-15 16:04 (5 h 56 min)";
        assert_eq!(shown, expected);

        // Past the retention period, the first gap goes.
        polls.polled(
            utc("2026-12-20 09:00"),
            utc("2026-12-20 09:02"),
            false,
            gap.to + 1,
        );
        assert_eq!(polls.gaps.len(), 1);
        for day in 0..MAX_GAPS as i64 + 7 {
            let at = utc("2027-01-01 09:00") + day * 86_400;
            polls.polled(at, at + 120, false, keep);
        }
        assert_eq!(polls.gaps.len(), MAX_GAPS);
        assert_eq!(polls.gaps[0].from, utc("2027-01-07 09:02"));
        let shown = polls.describe_at(utc("2027-06-01 00:00"), false, &tz);
        assert_eq!(shown.matches("\n      ").count(), SHOWN_GAPS + 1, "{shown}");
        assert!(shown.ends_with("\n      and 95 earlier"), "{shown}");
    }
}
