//! The time zone names Microsoft Graph takes: Windows' own. It takes only some IANA names, so
//! this agent's IANA name is mapped to its Windows name. On Windows, also the clock changes of a
//! zone by that name.

/// A Windows time zone a line, then the IANA names it stands for: CLDR's windowsZones, with the
/// zones whose clocks changed since as Windows has them now.
const ZONES: &str = include_str!("windows_zones.txt");

/// The Windows name of the time zone `iana` names; `UTC` when it has none, or isn't known.
fn from_iana(iana: Option<&str>) -> &'static str {
    ZONES
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(_, names)| names.split(' ').any(|name| Some(name) == iana))
        .map_or("UTC", |(windows, _)| windows)
}

/// This agent's time zone by its Windows name, else `UTC`.
pub(crate) fn local() -> String {
    #[cfg(windows)]
    if let Some(name) = key_name() {
        return name;
    }
    from_iana(crate::schedule::local_zone_name().as_deref()).to_owned()
}

/// The IANA name `name` as the list writes it, whatever its case, and the Windows name of its
/// zone. None when the list doesn't have it.
pub(crate) fn of_iana(name: &str) -> Option<(&'static str, &'static str)> {
    ZONES
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find_map(|(windows, names)| {
            let own = names
                .split(' ')
                .find(|own| own.eq_ignore_ascii_case(name))?;
            Some((own, windows))
        })
}

/// A time zone as Windows has it, with its clock changes of every year:
/// `DYNAMIC_TIME_ZONE_INFORMATION`.
#[cfg(windows)]
#[allow(dead_code)]
#[repr(C)]
pub(crate) struct Rules {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SystemTime,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SystemTime,
    daylight_bias: i32,
    key_name: [u16; 128],
    daylight_disabled: u8,
}

/// `SYSTEMTIME`: year, month, weekday, day, hour, minute, second and millisecond.
#[cfg(windows)]
type SystemTime = [u16; 8];

#[cfg(windows)]
impl Rules {
    fn empty() -> Self {
        // SAFETY: every field is an integer, for which zero is a value.
        unsafe { std::mem::zeroed() }
    }

    /// The name of its registry key, which is the same in every language.
    fn key_name(&self) -> Option<String> {
        let name = self.key_name.split(|unit| *unit == 0).next()?;
        String::from_utf16(name)
            .ok()
            .filter(|name| !name.is_empty())
    }

    /// The zone with the Windows name `windows`, when this Windows has it.
    pub(crate) fn named(windows: &str) -> Option<Self> {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn EnumDynamicTimeZoneInformation(index: u32, zone: *mut Rules) -> u32;
        }
        const ERROR_SUCCESS: u32 = 0;
        for index in 0.. {
            let mut zone = Self::empty();
            // SAFETY: Windows writes one structure of this layout.
            if unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) } != ERROR_SUCCESS {
                break;
            }
            if zone.key_name().as_deref() == Some(windows) {
                return Some(zone);
            }
        }
        None
    }

    /// How far its clock is ahead of UTC at `at_s` (Unix seconds), in seconds.
    pub(crate) fn offset_s(&self, at_s: i64) -> Option<i64> {
        use chrono::{DateTime, Datelike, NaiveDate, Timelike};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SystemTimeToTzSpecificLocalTimeEx(
                zone: *const Rules,
                utc: *const SystemTime,
                local: *mut SystemTime,
            ) -> i32;
        }
        let at = DateTime::from_timestamp(at_s, 0)?;
        let utc: SystemTime = [
            u16::try_from(at.year()).ok()?,
            u16::try_from(at.month()).ok()?,
            0,
            u16::try_from(at.day()).ok()?,
            u16::try_from(at.hour()).ok()?,
            u16::try_from(at.minute()).ok()?,
            u16::try_from(at.second()).ok()?,
            0,
        ];
        let mut local: SystemTime = [0; 8];
        // SAFETY: the three are structures of these layouts, and Windows writes only the last.
        if unsafe { SystemTimeToTzSpecificLocalTimeEx(self, &utc, &mut local) } == 0 {
            return None;
        }
        let [year, month, _, day, hour, minute, second, _] = local.map(u32::from);
        let shown = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?
            .and_hms_opt(hour, minute, second)?;
        Some(shown.and_utc().timestamp() - at_s)
    }
}

/// The name of the time zone Windows is set to. None when Windows doesn't say, or when it is set
/// not to change the clock for daylight saving time, as that zone does.
#[cfg(windows)]
fn key_name() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDynamicTimeZoneInformation(zone: *mut Rules) -> u32;
    }
    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    let mut zone = Rules::empty();
    // SAFETY: Windows writes one structure of this layout.
    let known = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    if known == TIME_ZONE_ID_INVALID || zone.daylight_disabled != 0 {
        return None;
    }
    zone.key_name()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_iana_zone_is_named_as_microsoft_graph_takes_it() {
        for (iana, windows) in [
            ("Etc/UTC", "UTC"),
            ("Etc/Universal", "UTC"),
            ("Zulu", "UTC"),
            ("Asia/Calcutta", "India Standard Time"),
            ("Asia/Kolkata", "India Standard Time"),
            ("Europe/Kiev", "FLE Standard Time"),
            ("Europe/Kyiv", "FLE Standard Time"),
            ("Europe/Madrid", "Romance Standard Time"),
            ("America/New_York", "Eastern Standard Time"),
            ("America/Vancouver", "British Columbia Standard Time"),
            ("Mars/Olympus_Mons", "UTC"),
        ] {
            assert_eq!(from_iana(Some(iana)), windows, "{iana}");
        }
        assert_eq!(from_iana(None), "UTC");
    }
}
