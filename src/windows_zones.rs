//! The time zone names Microsoft Graph takes: Windows' own. It takes only some IANA names, so
//! this agent's IANA name is mapped to its Windows name.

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

/// The name of the time zone Windows is set to. None when Windows doesn't say, or when it is set
/// not to change the clock for daylight saving time, as that zone does.
#[cfg(windows)]
fn key_name() -> Option<String> {
    /// `DYNAMIC_TIME_ZONE_INFORMATION`.
    #[allow(dead_code)]
    #[repr(C)]
    struct Zone {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
        key_name: [u16; 128],
        daylight_disabled: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDynamicTimeZoneInformation(zone: *mut Zone) -> u32;
    }
    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    // SAFETY: every field is an integer, for which zero is a value.
    let mut zone: Zone = unsafe { std::mem::zeroed() };
    // SAFETY: Windows writes one structure of this layout.
    let known = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    if known == TIME_ZONE_ID_INVALID || zone.daylight_disabled != 0 {
        return None;
    }
    let name = zone.key_name.split(|unit| *unit == 0).next()?;
    String::from_utf16(name)
        .ok()
        .filter(|name| !name.is_empty())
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
