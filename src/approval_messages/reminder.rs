//! When the people a message asked for an approval are reminded of it (#4783): after how many
//! working hours, if at all ([`Remind`]), and which hours those are ([`WorkingHours`]), as the
//! owner sets them for a repository. Both are written in one way everywhere: as `8h` and as
//! `mon-fri 09:00-17:00 Europe/Berlin`. [`Reminder`] counts them. Whether a reminder goes out is
//! the [`super::outbox`]'s to say.
//!
//! Only the time within the working hours counts, by their zone's clock, and a reminder goes only
//! within them: one whose hours are over as they end goes when they begin again. So 8 hours of
//! days from 9 to 17 after 9:00 on a Friday are over at 9:00 on Monday.

use std::fmt;
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, Days, NaiveDate, NaiveTime, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::zones::{Twice, Zone};

/// The most working hours before a reminder.
pub const MAX_HOURS: u32 = 40;
/// The fewest minutes of working hours in a day.
const MIN_MINUTES: u16 = 60;
const DAY_MINUTES: u16 = 24 * 60;
/// How many days a reminder is looked for in: more than [`MAX_HOURS`] of an hour a week take.
const DAYS: usize = 400;
const HOUR_MS: i64 = 60 * 60 * 1000;

const WEEK: [(Weekday, &str); 7] = [
    (Weekday::Mon, "mon"),
    (Weekday::Tue, "tue"),
    (Weekday::Wed, "wed"),
    (Weekday::Thu, "thu"),
    (Weekday::Fri, "fri"),
    (Weekday::Sat, "sat"),
    (Weekday::Sun, "sun"),
];

/// Whether a reminder follows a message: `off`, or after so many working hours, as `8h`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Remind {
    #[default]
    Off,
    After(u32),
}

impl FromStr for Remind {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let given = text.trim().to_ascii_lowercase();
        if given == "off" {
            return Ok(Self::Off);
        }
        given
            .strip_suffix('h')
            .filter(|hours| hours.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|hours| hours.parse().ok())
            .filter(|hours| (1..=MAX_HOURS).contains(hours))
            .map(Self::After)
            .with_context(|| {
                format!(
                    "“{text}” isn't a reminder: give off, or 1h to {MAX_HOURS}h (working hours)"
                )
            })
    }
}

impl TryFrom<String> for Remind {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Remind> for String {
    fn from(remind: Remind) -> Self {
        remind.to_string()
    }
}

impl fmt::Display for Remind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::After(hours) => write!(f, "{hours}h"),
        }
    }
}

/// The hours a reminder counts: on some days of the week, between two times of a zone's clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WorkingHours {
    /// From Monday on; at least one is.
    days: [bool; 7],
    /// Minutes from midnight.
    from: u16,
    to: u16,
    /// The zone's IANA name; none is the boss's own.
    zone: Option<String>,
}

impl Default for WorkingHours {
    fn default() -> Self {
        Self {
            days: [true, true, true, true, true, false, false],
            from: 9 * 60,
            to: 17 * 60,
            zone: None,
        }
    }
}

impl WorkingHours {
    /// Them with their zone's name as its list writes it, or why they can't be counted here.
    pub fn checked(self) -> Result<Self> {
        let zone = self.zone()?.name().map(str::to_owned);
        Ok(Self { zone, ..self })
    }

    fn zone(&self) -> Result<Zone> {
        let Some(name) = &self.zone else {
            return Ok(Zone::local());
        };
        Zone::named(name).with_context(|| {
            format!(
                "this machine knows no time zone “{name}”: give its IANA name, such as \
                 Europe/Berlin, or none for the boss's own"
            )
        })
    }

    /// The names of its days, from Monday on.
    fn day_names(&self) -> Vec<&'static str> {
        (WEEK.iter().zip(self.days))
            .filter(|(_, works)| *works)
            .map(|((_, name), _)| *name)
            .collect()
    }

    /// Its parts, for a form: `days`, `from`, `to` and `zone`, which is null for the boss's own.
    pub fn parts(&self) -> Value {
        json!({
            "days": self.day_names(),
            "from": clock(self.from),
            "to": clock(self.to),
            "zone": self.zone,
        })
    }

    /// Them as the settings show them, also saying whose zone it is when none is named.
    pub fn describe(&self) -> String {
        match &self.zone {
            Some(_) => self.to_string(),
            None => format!("{self}, in the boss's time zone"),
        }
    }

    /// When the working hours of `day` begin and end by `zone`, if it has any.
    fn on(&self, day: NaiveDate, zone: &Zone) -> Option<(i64, i64)> {
        if !self.days[day.weekday().num_days_from_monday() as usize] {
            return None;
        }
        let at = |minutes: u16, twice| {
            let day = day + Days::new(u64::from(minutes / DAY_MINUTES));
            let minutes = u32::from(minutes % DAY_MINUTES);
            let time = NaiveTime::from_num_seconds_from_midnight_opt(minutes * 60, 0)?;
            zone.at(day.and_time(time), twice)
        };
        Some((at(self.from, Twice::First)?, at(self.to, Twice::Second)?))
    }
}

/// The days as ranges with commas between, the hours, and the zone's name if it has one.
impl fmt::Display for WorkingHours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for at in (0..7).filter(|&at| self.days[at]) {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == at => *last = at,
                _ => runs.push((at, at)),
            }
        }
        let days: Vec<String> = (runs.iter())
            .map(|&(first, last)| match first == last {
                true => WEEK[first].1.to_owned(),
                false => format!("{}-{}", WEEK[first].1, WEEK[last].1),
            })
            .collect();
        write!(
            f,
            "{} {}-{}",
            days.join(","),
            clock(self.from),
            clock(self.to)
        )?;
        match &self.zone {
            Some(zone) => write!(f, " {zone}"),
            None => Ok(()),
        }
    }
}

/// Reads what `Display` writes. Whether this machine knows the zone is [`WorkingHours::checked`]'s
/// to say, so that settings with one it no longer knows can still be read.
impl FromStr for WorkingHours {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.split_whitespace().collect();
        let (named, hours, zone) = match parts[..] {
            [days, hours] => (days, hours, None),
            [days, hours, zone] => (days, hours, Some(zone.to_owned())),
            _ => bail!(
                "“{text}” isn't working hours: give days, hours and, for another than the boss's, \
                 a time zone, such as “mon-fri 09:00-17:00 Europe/Berlin”"
            ),
        };
        let mut days = [false; 7];
        for part in named.split(',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (mut day, last) = (weekday(first)?, weekday(last)?);
            days[day.num_days_from_monday() as usize] = true;
            while day != last {
                day = day.succ();
                days[day.num_days_from_monday() as usize] = true;
            }
        }
        let (from, to) = hours
            .split_once('-')
            .with_context(|| format!("“{hours}” isn't hours of a day, such as 09:00-17:00"))?;
        let (from, to) = (minutes(from)?, minutes(to)?);
        ensure!(
            to >= from + MIN_MINUTES,
            "working hours last at least an hour and end on the day they begin, unlike {hours}"
        );
        Ok(Self {
            days,
            from,
            to,
            zone,
        })
    }
}

impl TryFrom<String> for WorkingHours {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<WorkingHours> for String {
    fn from(hours: WorkingHours) -> Self {
        hours.to_string()
    }
}

fn weekday(text: &str) -> Result<Weekday> {
    let day = text.parse().ok();
    day.with_context(|| format!("“{text}” isn't a day of the week: give mon, tue and so on"))
}

/// The minutes from midnight of a time such as `9:00`, up to `24:00`.
fn minutes(text: &str) -> Result<u16> {
    let read = || {
        let (hour, minute) = text.split_once(':')?;
        let digits = |part: &str| part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit());
        if !digits(hour) || !digits(minute) || minute.len() < 2 {
            return None;
        }
        let (hour, minute): (u16, u16) = (hour.parse().ok()?, minute.parse().ok()?);
        Some(hour * 60 + minute).filter(|at| minute < 60 && *at <= DAY_MINUTES)
    };
    read().with_context(|| format!("“{text}” isn't a time of day, such as 09:00"))
}

fn clock(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// When a repository's reminders go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    after_hours: u32,
    hours: WorkingHours,
    zone: Zone,
}

impl Reminder {
    /// The one these settings come to: none while it is off. An error says why the working hours
    /// can't be counted.
    pub fn of(remind: Remind, hours: &WorkingHours) -> Result<Option<Self>> {
        let Remind::After(after_hours) = remind else {
            return Ok(None);
        };
        Ok(Some(Self {
            after_hours,
            hours: hours.clone(),
            zone: hours.zone()?,
        }))
    }

    /// When one is due for a message of `asked_ms` (Unix milliseconds).
    pub fn due_ms(&self, asked_ms: i64) -> Option<i64> {
        self.after(asked_ms, i64::from(self.after_hours) * HOUR_MS)
    }

    /// `at_ms` within the working hours, else when they begin next.
    pub fn within_ms(&self, at_ms: i64) -> Option<i64> {
        self.after(at_ms, 0)
    }

    /// The first time within the working hours when `worked_ms` of them have passed since
    /// `since_ms`.
    fn after(&self, since_ms: i64, worked_ms: i64) -> Option<i64> {
        let mut left = worked_ms;
        let first = self.zone.shows(since_ms)?.date();
        let days = first.iter_days().take(DAYS);
        for (begins, ends) in days.filter_map(|day| self.hours.on(day, &self.zone)) {
            let begins = begins.max(since_ms);
            if begins >= ends {
                continue;
            }
            if left < ends - begins {
                return Some(begins + left);
            }
            left -= ends - begins;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Local, Timelike};

    use super::*;

    fn ms(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp_millis()
    }

    fn reminder(remind: &str, hours: &str) -> Reminder {
        let hours = hours.parse().unwrap();
        Reminder::of(remind.parse().unwrap(), &hours)
            .unwrap()
            .unwrap()
    }

    /// When the reminder of `remind` in `hours` is due for a message of `asked`, in UTC.
    fn due(remind: &str, hours: &str, asked: &str) -> String {
        let due = reminder(remind, hours).due_ms(ms(asked)).unwrap();
        DateTime::from_timestamp_millis(due)
            .unwrap()
            .format("%a %m-%d %H:%M")
            .to_string()
    }

    #[test]
    fn only_working_hours_count_and_the_weekend_has_none() {
        let week = "mon-fri 09:00-17:00 UTC";
        for (remind, asked, expected) in [
            // 12 June 2026 is a Friday.
            ("3h", "2026-06-12T10:00:00Z", "Fri 06-12 13:00"),
            ("8h", "2026-06-12T15:30:00Z", "Mon 06-15 15:30"),
            ("1h", "2026-06-13T12:00:00Z", "Mon 06-15 10:00"),
            ("2h", "2026-06-12T20:00:00Z", "Mon 06-15 11:00"),
            ("2h", "2026-06-15T03:00:00Z", "Mon 06-15 11:00"),
            // Over as the day ends, it goes when the next begins.
            ("8h", "2026-06-12T09:00:00Z", "Mon 06-15 09:00"),
            ("40h", "2026-06-12T09:00:00Z", "Fri 06-19 09:00"),
        ] {
            assert_eq!(due(remind, week, asked), expected, "{remind} {asked}");
        }
        // The fewest hours a week there can be.
        let scarce = due("40h", "sat 10:00-11:00 UTC", "2026-06-12T09:00:00Z");
        assert_eq!(scarce, "Sat 03-20 10:00");
    }

    #[test]
    fn a_change_of_clocks_moves_the_hours_and_counts_only_time_that_passed() {
        // Berlin is an hour ahead of UTC until Sunday 29 March 2026, then two.
        let week = "mon-fri 09:00-17:00 Europe/Berlin";
        assert_eq!(due("8h", week, "2026-03-27T14:00:00Z"), "Mon 03-30 13:00");
        assert_eq!(due("8h", week, "2026-10-23T13:00:00Z"), "Mon 10-26 14:00");
        // The Sunday itself has 23 hours in spring and 25 in autumn.
        let whole = "sun 00:00-24:00 Europe/Berlin";
        assert_eq!(due("23h", whole, "2026-03-28T12:00:00Z"), "Sat 04-04 22:00");
        assert_eq!(due("24h", whole, "2026-10-24T12:00:00Z"), "Sun 10-25 22:00");
        // Hours that begin in the hour the clock skips begin when it was skipped.
        let night = "sun 02:30-06:00 Europe/Berlin";
        assert_eq!(due("1h", night, "2026-03-28T12:00:00Z"), "Sun 03-29 02:00");
    }

    #[test]
    fn the_hours_are_those_of_their_own_time_zone() {
        let asked = "2026-06-12T12:00:00Z";
        for (zone, expected) in [
            ("America/New_York", "Fri 06-12 15:00"),
            ("Europe/Berlin", "Fri 06-12 14:00"),
            // Its Friday is over.
            ("Asia/Tokyo", "Mon 06-15 02:00"),
        ] {
            let week = format!("mon-fri 09:00-17:00 {zone}");
            assert_eq!(due("2h", &week, asked), expected, "{zone}");
        }

        // The boss's own, by default: an hour after they begin on Monday 15 June.
        let boss = Reminder::of(Remind::After(1), &WorkingHours::default());
        let due = boss.unwrap().unwrap().due_ms(ms("2026-06-13T12:00:00Z"));
        let due = DateTime::from_timestamp_millis(due.unwrap()).unwrap();
        let due = due.with_timezone(&Local);
        assert_eq!((due.day(), due.hour(), due.minute()), (15, 10, 0));
    }

    #[test]
    fn a_late_reminder_goes_only_within_the_hours() {
        let reminder = reminder("1h", "mon-fri 09:00-17:00 UTC");
        let within = |at: &str| reminder.within_ms(ms(at)).unwrap();
        for at in ["2026-06-12T09:00:00Z", "2026-06-12T16:59:59Z"] {
            assert_eq!(within(at), ms(at));
        }
        for at in ["2026-06-12T17:00:00Z", "2026-06-14T10:00:00Z"] {
            assert_eq!(within(at), ms("2026-06-15T09:00:00Z"), "{at}");
        }
    }

    #[test]
    fn values_are_written_in_one_way_and_wrong_ones_refused_with_why() {
        for (given, written) in [("OFF", "off"), (" 8H ", "8h"), ("40h", "40h")] {
            assert_eq!(given.parse::<Remind>().unwrap().to_string(), written);
        }
        for wrong in ["", "0h", "41h", "8", "8m", "-1h", "+8h", "h", "1.5h", "on"] {
            let error = wrong.parse::<Remind>().unwrap_err().to_string();
            assert!(error.contains("1h to 40h"), "{wrong}: {error}");
        }

        let hours = |text: &str| text.parse::<WorkingHours>()?.checked();
        for (given, written) in [
            ("mon-fri 9:00-17:00", "mon-fri 09:00-17:00"),
            (
                "Sunday-thu 08:30-24:00 asia/jerusalem",
                "mon-thu,sun 08:30-24:00 Asia/Jerusalem",
            ),
            ("wed,mon,wed 10:00-11:00 utc", "mon,wed 10:00-11:00 UTC"),
        ] {
            let read = hours(given).unwrap();
            assert_eq!(read.to_string(), written);
            assert_eq!(hours(written).unwrap(), read);
        }
        assert_eq!(WorkingHours::default().to_string(), "mon-fri 09:00-17:00");
        for (wrong, why) in [
            ("mon-fri", "isn't working hours"),
            ("mon-fri 9-17", "isn't a time of day"),
            ("mon-fri 09:00-25:00", "isn't a time of day"),
            ("mon-fri 09:60-17:00", "isn't a time of day"),
            ("someday 09:00-17:00", "isn't a day"),
            (", 09:00-17:00", "isn't a day"),
            ("mon-fri 17:00-09:00", "end on the day they begin"),
            ("mon-fri 09:00-09:59", "at least an hour"),
            ("mon-fri 09:00-17:00 Mars/Base", "no time zone “Mars/Base”"),
        ] {
            let error = format!("{:#}", hours(wrong).unwrap_err());
            assert!(error.contains(why), "{wrong}: {error}");
        }
    }
}
