//! The clock for dates and ages shown by one UI. Timeouts still use real elapsed time.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDate, Utc};

#[derive(Clone, Copy, Default)]
pub(super) struct Clock {
    fixed: Option<Duration>,
}

impl Clock {
    /// Only an explicit test fixture may supply a time, even for a loopback UI.
    pub fn new(fixture_ms: Option<u64>, local_agent: bool, bind: SocketAddr) -> Self {
        let fixed = fixture_ms
            .filter(|_| local_agent && bind.ip().is_loopback())
            .filter(|&ms| ms <= DateTime::<Utc>::MAX_UTC.timestamp_millis() as u64)
            .map(Duration::from_millis);
        Self { fixed }
    }

    fn since_epoch(self) -> Duration {
        self.fixed.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
        })
    }

    pub fn ms(self) -> u128 {
        self.since_epoch().as_millis()
    }

    pub fn millis(self) -> u64 {
        u64::try_from(self.ms()).unwrap_or(u64::MAX)
    }

    pub fn secs(self) -> u64 {
        self.since_epoch().as_secs()
    }

    pub fn utc(self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.ms() as i64).unwrap_or(DateTime::<Utc>::MAX_UTC)
    }

    pub fn today(self) -> NaiveDate {
        self.utc().with_timezone(&Local).date_naive()
    }
}

impl crate::workiq::audit::Clock for Clock {
    fn now(&self) -> DateTime<Local> {
        self.utc().with_timezone(&Local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_clock_requires_both_listeners_on_loopback_and_a_valid_time() {
        let local = "127.0.0.1:0".parse().unwrap();
        let wide = "0.0.0.0:0".parse().unwrap();
        let ms = Some(1_738_324_800_000);
        assert!(Clock::new(None, true, local).fixed.is_none());
        assert!(Clock::new(ms, false, local).fixed.is_none());
        assert!(Clock::new(ms, true, wide).fixed.is_none());
        assert!(Clock::new(Some(u64::MAX), true, local).fixed.is_none());
        let clock = Clock::new(ms, true, "[::1]:0".parse().unwrap());
        assert_eq!(clock.utc().to_rfc3339(), "2025-01-31T12:00:00+00:00");
    }
}
