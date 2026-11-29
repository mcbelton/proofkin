use std::env::{self, VarError};
use std::time::Duration;

/// A deadline budget for an expected result, not for assertions about timing.
pub(crate) fn wait() -> Duration {
    let secs = match env::var("PROOFKIN_TEST_WAIT_SECS") {
        Ok(value) => value
            .parse()
            .expect("PROOFKIN_TEST_WAIT_SECS must be a nonnegative integer in seconds"),
        Err(VarError::NotPresent) => 300,
        Err(err) => panic!("could not read PROOFKIN_TEST_WAIT_SECS: {err}"),
    };
    Duration::from_secs(secs)
}
