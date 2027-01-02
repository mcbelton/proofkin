//! The time zones of the working hours a reminder counts (#4783): the boss's own, or one by its
//! IANA name, with the clock changes this machine's system knows of. Windows has them under names
//! of its own, and the others in the zoneinfo files.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use chrono::{Local, NaiveDateTime, TimeZone};

#[cfg(unix)]
use self::zoneinfo::Rules;
#[cfg(windows)]
use crate::windows_zones::Rules;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A time zone this machine knows.
#[derive(Clone)]
pub struct Zone {
    /// Its IANA name; none for the boss's own, whatever that is at the time.
    name: Option<String>,
    rules: Option<Arc<Rules>>,
}

impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Zone {}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Zone").field(&self.name).finish()
    }
}

/// Which of the two instants a time that the clock shows twice is, when it is set back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Twice {
    First,
    Second,
}

impl Zone {
    /// The boss's own.
    pub fn local() -> Self {
        Self {
            name: None,
            rules: None,
        }
    }

    /// The zone with the IANA name `name`, in any case, when this machine knows it.
    pub fn named(name: &str) -> Option<Self> {
        /// Those looked up before: each is asked for on every look at what waits.
        static KNOWN: LazyLock<Mutex<HashMap<String, Zone>>> = LazyLock::new(Mutex::default);
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(zone) = known.get(name) {
            return Some(zone.clone());
        }
        let (own, rules) = look_up(name)?;
        let zone = Self {
            name: Some(own),
            rules: Some(Arc::new(rules)),
        };
        known.insert(name.to_owned(), zone.clone());
        Some(zone)
    }

    /// Its IANA name; none for the boss's own.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// How far its clock is ahead of UTC at `at_ms`, in milliseconds.
    fn offset_ms(&self, at_ms: i64) -> Option<i64> {
        let at_s = at_ms.div_euclid(1000);
        let offset_s = match &self.rules {
            Some(rules) => rules.offset_s(at_s)?,
            None => {
                let at = Local.timestamp_opt(at_s, 0).single()?;
                i64::from(at.offset().local_minus_utc())
            }
        };
        Some(offset_s * 1000)
    }

    /// What its clock shows at `at_ms`.
    pub fn shows(&self, at_ms: i64) -> Option<NaiveDateTime> {
        let shown = at_ms.checked_add(self.offset_ms(at_ms)?)?;
        Some(chrono::DateTime::from_timestamp_millis(shown)?.naive_utc())
    }

    /// When its clock shows `time`, in Unix milliseconds. A time the clock skips is when it is
    /// set forward.
    pub fn at(&self, time: NaiveDateTime, twice: Twice) -> Option<i64> {
        let wall = time.and_utc().timestamp_millis();
        let before = self.offset_ms(wall - DAY_MS)?;
        let after = self.offset_ms(wall + DAY_MS)?;
        let (first, second) = (wall - before.max(after), wall - before.min(after));
        let shows = |at: i64| self.offset_ms(at) == Some(wall - at);
        match (shows(first), shows(second)) {
            (true, true) if twice == Twice::Second => return Some(second),
            (true, _) => return Some(first),
            (false, true) => return Some(second),
            (false, false) => {}
        }
        // The clock is set forward over it, between the two.
        let (mut old, mut new) = (first, second);
        while new - old > 1 {
            let middle = old + (new - old) / 2;
            if self.offset_ms(middle)? == before {
                old = middle;
            } else {
                new = middle;
            }
        }
        Some(new)
    }
}

/// The zone's name as the zone list writes it, and its clock changes.
#[cfg(windows)]
fn look_up(name: &str) -> Option<(String, Rules)> {
    let (own, windows) = crate::windows_zones::of_iana(name)?;
    Some((own.to_owned(), Rules::named(windows)?))
}

#[cfg(unix)]
fn look_up(name: &str) -> Option<(String, Rules)> {
    let own = crate::windows_zones::of_iana(name).map_or(name, |(own, _)| own);
    // A name is a path in the folder of zones, and never leads out of it.
    let plain = |part: &str| {
        !part.is_empty() && (part.bytes()).all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b))
    };
    if !own.split('/').all(plain) {
        return None;
    }
    let file = [
        "/usr/share/zoneinfo",
        "/usr/lib/zoneinfo",
        "/usr/share/lib/zoneinfo",
    ]
    .iter()
    .find_map(|dir| std::fs::read(std::path::Path::new(dir).join(own)).ok())?;
    Some((own.to_owned(), Rules::read(&file)?))
}

/// The zoneinfo files of Unix (RFC 8536).
#[cfg(any(unix, test))]
mod zoneinfo {
    use chrono::{DateTime, Datelike, Days, NaiveDate};

    /// A zone's clock changes.
    pub struct Rules {
        /// When each of the listed changes is (Unix seconds), oldest first, and the offset from
        /// UTC since then, in seconds.
        changes: Vec<(i64, i64)>,
        /// The offset before the first.
        first: i64,
        /// The rule for what follows the last.
        then: Option<Yearly>,
    }

    /// A zone's rule for all years, as in `CET-1CEST,M3.5.0,M10.5.0/3`.
    struct Yearly {
        standard: i64,
        /// The offset of the daylight saving time, and when that begins and ends.
        daylight: Option<(i64, Day, Day)>,
    }

    /// The `week`th `weekday` of `month`, from 0 for Sunday and with 5 for the last, and the
    /// seconds from its midnight by the clock before the change.
    struct Day {
        month: u32,
        week: u32,
        weekday: u32,
        seconds: i64,
    }

    /// The lengths of a header and of the parts of the data after it.
    const HEADER: usize = 44;

    /// The counts in the header `data` begins with: UT, standard and leap indicators, changes,
    /// types and characters.
    fn counts(data: &[u8]) -> Option<[usize; 6]> {
        let header = data.get(..HEADER)?;
        if !header.starts_with(b"TZif") {
            return None;
        }
        let mut counts = [0; 6];
        for (count, bytes) in counts.iter_mut().zip(header[20..].as_chunks::<4>().0) {
            *count = usize::try_from(u32::from_be_bytes(*bytes)).ok()?;
        }
        Some(counts)
    }

    impl Rules {
        /// Those in the zoneinfo file `file`, of version 2 or later. None for any other.
        pub fn read(file: &[u8]) -> Option<Self> {
            if *file.get(4)? < b'2' {
                return None;
            }
            // The first part has the changes in 32 bits, for version 1.
            let [ut, standard, leap, times, types, chars] = counts(file)?;
            let skipped = times * 5 + types * 6 + chars + leap * 8 + standard + ut;
            let file = file.get(HEADER + skipped..)?;
            let [ut, standard, leap, times, types, chars] = counts(file)?;
            let data = file.get(HEADER..)?;
            let (at, data) = data.split_at_checked(times * 8)?;
            let (kinds, data) = data.split_at_checked(times)?;
            let (offsets, data) = data.split_at_checked(types * 6)?;
            let offset = |kind: usize| {
                let bytes = offsets.get(kind * 6..kind * 6 + 4)?;
                Some(i64::from(i32::from_be_bytes(bytes.try_into().ok()?)))
            };
            let changes = (at.as_chunks::<8>().0.iter().zip(kinds))
                .map(|(at, kind)| Some((i64::from_be_bytes(*at), offset(usize::from(*kind))?)))
                .collect::<Option<Vec<_>>>()?;
            let rule = data.get(chars + leap * 12 + standard + ut..)?;
            let rule = std::str::from_utf8(rule).ok()?.trim_matches('\n');
            Some(Self {
                changes,
                first: offset(0)?,
                then: Yearly::read(rule),
            })
        }

        /// How far the zone's clock is ahead of UTC at `at_s`, in seconds.
        pub fn offset_s(&self, at_s: i64) -> Option<i64> {
            let past = self.changes.partition_point(|(at, _)| *at <= at_s);
            if past == self.changes.len()
                && let Some(then) = &self.then
            {
                return then.offset_s(at_s);
            }
            Some(match past.checked_sub(1) {
                Some(last) => self.changes[last].1,
                None => self.first,
            })
        }
    }

    impl Yearly {
        /// The rule `text`, when its changes are on weekdays of a month, as all are now.
        fn read(text: &str) -> Option<Self> {
            let rest = after_name(text)?;
            let (west, rest) = duration(rest)?;
            let standard = -west;
            if rest.is_empty() {
                return Some(Self {
                    standard,
                    daylight: None,
                });
            }
            let rest = after_name(rest)?;
            let (daylight, rest) = match rest.strip_prefix(',') {
                Some(rest) => (standard + 3600, rest),
                None => {
                    let (west, rest) = duration(rest)?;
                    (-west, rest.strip_prefix(',')?)
                }
            };
            let (begins, ends) = rest.split_once(',')?;
            Some(Self {
                standard,
                daylight: Some((daylight, Day::read(begins)?, Day::read(ends)?)),
            })
        }

        fn offset_s(&self, at_s: i64) -> Option<i64> {
            let Some((daylight, begins, ends)) = &self.daylight else {
                return Some(self.standard);
            };
            let year = DateTime::from_timestamp(at_s + self.standard, 0)?.year();
            let begins = begins.in_year(year)? - self.standard;
            let ends = ends.in_year(year)? - daylight;
            let saves = if begins < ends {
                (begins..ends).contains(&at_s)
            } else {
                !(ends..begins).contains(&at_s)
            };
            Some(if saves { *daylight } else { self.standard })
        }
    }

    /// What follows the zone abbreviation `text` begins with: letters, or anything in `<>`.
    fn after_name(text: &str) -> Option<&str> {
        if let Some(quoted) = text.strip_prefix('<') {
            return Some(quoted.split_once('>')?.1);
        }
        let rest = text.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        (rest.len() < text.len()).then_some(rest)
    }

    /// The seconds of the `[+-]hh[:mm[:ss]]` that `text` begins with, and what follows it.
    fn duration(text: &str) -> Option<(i64, &str)> {
        let (sign, digits) = match text.strip_prefix('-') {
            Some(rest) => (-1, rest),
            None => (1, text.strip_prefix('+').unwrap_or(text)),
        };
        let end = digits
            .find(|c: char| !c.is_ascii_digit() && c != ':')
            .unwrap_or(digits.len());
        let (time, rest) = digits.split_at(end);
        let mut seconds = 0;
        let mut unit = 3600;
        for part in time.split(':') {
            seconds += part.parse::<i64>().ok()? * unit;
            unit /= 60;
        }
        Some((sign * seconds, rest))
    }

    impl Day {
        fn read(text: &str) -> Option<Self> {
            let (day, seconds) = match text.split_once('/') {
                Some((day, time)) => (day, duration(time)?.0),
                None => (text, 2 * 3600),
            };
            let mut parts = day.strip_prefix('M')?.split('.').map(str::parse);
            let mut next = || parts.next()?.ok();
            Some(Self {
                month: next()?,
                week: next()?,
                weekday: next()?,
                seconds,
            })
        }

        /// When it is in `year`, by the clock before the change, as seconds like Unix time's.
        fn in_year(&self, year: i32) -> Option<i64> {
            let first = NaiveDate::from_ymd_opt(year, self.month, 1)?;
            let ahead = (7 + self.weekday - first.weekday().num_days_from_sunday()) % 7;
            let mut day = first + Days::new(u64::from(ahead + 7 * (self.week.checked_sub(1)?)));
            while day.month() != self.month {
                day = day - Days::new(7);
            }
            let midnight = day.and_hms_opt(0, 0, 0)?.and_utc().timestamp();
            Some(midnight + self.seconds)
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    fn time(month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    fn utc(month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        time(month, day, hour, minute).and_utc().timestamp_millis()
    }

    #[test]
    fn a_zone_is_found_in_any_case_and_goes_by_its_own_clock_changes() {
        let berlin = Zone::named("europe/berlin").unwrap();
        assert_eq!(berlin.name(), Some("Europe/Berlin"));
        assert_eq!(berlin.shows(utc(1, 15, 8, 0)), Some(time(1, 15, 9, 0)));
        assert_eq!(berlin.shows(utc(7, 15, 8, 0)), Some(time(7, 15, 10, 0)));
        for unknown in ["Mars/Olympus_Mons", "", "../etc/passwd", "/etc/localtime"] {
            assert_eq!(Zone::named(unknown), None, "{unknown}");
        }

        let at = |month, day, hour, minute, twice| {
            berlin.at(time(month, day, hour, minute), twice).unwrap()
        };
        // 29 March goes from 2:00 to 3:00.
        for twice in [Twice::First, Twice::Second] {
            assert_eq!(at(3, 29, 1, 59, twice), utc(3, 29, 0, 59));
            assert_eq!(at(3, 29, 2, 30, twice), utc(3, 29, 1, 0));
            assert_eq!(at(3, 29, 3, 0, twice), utc(3, 29, 1, 0));
        }
        // 25 October has 2:00 to 3:00 twice.
        assert_eq!(at(10, 25, 2, 30, Twice::First), utc(10, 25, 0, 30));
        assert_eq!(at(10, 25, 2, 30, Twice::Second), utc(10, 25, 1, 30));
    }

    /// A zoneinfo file with the change at `at`, from the first offset to the second, and `rule`.
    fn file(at: i64, offsets: [i32; 2], rule: &str) -> Vec<u8> {
        let header = |times: u32, types: u32| {
            let mut header = b"TZif2".to_vec();
            header.resize(20, 0);
            for count in [0, 0, 0, times, types, 4] {
                header.extend(count.to_be_bytes());
            }
            header
        };
        let mut file = header(0, 1);
        file.extend([0; 6 + 4]);
        file.extend(header(1, 2));
        file.extend(at.to_be_bytes());
        file.push(1);
        for offset in offsets {
            file.extend(offset.to_be_bytes());
            file.extend([0, 0]);
        }
        file.extend(b"ABC\0");
        file.extend(format!("\n{rule}\n").bytes());
        file
    }

    /// What Unix reads is tested on every platform, with files made here.
    #[test]
    fn a_zoneinfo_file_gives_its_listed_changes_and_then_its_rule() {
        let rules = |rule: &str| zoneinfo::Rules::read(&file(1_000, [60, 120], rule)).unwrap();
        let hours = |rule: &str, month, day, hour, minute| {
            let offset = rules(rule).offset_s(utc(month, day, hour, minute) / 1000);
            offset.unwrap() as f64 / 3600.0
        };
        let berlin = "CET-1CEST,M3.5.0,M10.5.0/3";
        assert_eq!(rules(berlin).offset_s(999), Some(60));
        assert_eq!(hours(berlin, 3, 29, 0, 59), 1.0);
        assert_eq!(hours(berlin, 3, 29, 1, 0), 2.0);
        assert_eq!(hours(berlin, 10, 25, 0, 59), 2.0);
        assert_eq!(hours(berlin, 10, 25, 1, 0), 1.0);
        // South of the equator it holds over the new year.
        let sydney = "AEST-10AEDT,M10.1.0,M4.1.0/3";
        assert_eq!(hours(sydney, 1, 1, 0, 0), 11.0);
        assert_eq!(hours(sydney, 7, 1, 0, 0), 10.0);
        // Ireland's winter is the exception to its standard time.
        let dublin = "IST-1GMT0,M10.5.0,M3.5.0/1";
        assert_eq!(hours(dublin, 1, 1, 0, 0), 0.0);
        assert_eq!(hours(dublin, 7, 1, 0, 0), 1.0);
        assert_eq!(hours("<+0545>-5:45", 7, 1, 0, 0), 5.75);
        // Without a rule that is understood, the last change holds.
        assert_eq!(rules("").offset_s(1_000_000), Some(120));

        let whole = file(1_000, [60, 120], berlin);
        for cut in [0, 4, 43, 60, 110] {
            assert!(zoneinfo::Rules::read(&whole[..cut]).is_none(), "{cut}");
        }
    }
}
