use std::path::PathBuf;
use std::time::Duration;

/// Run this test alone in a child with a private check queue. Otherwise even a one-line
/// check can sit behind another test's deliberately hanging check in the suite's shared home.
pub(crate) async fn private_home() -> Option<PathBuf> {
    const TEST_HOME: &str = "PROOFKIN_TEST_CHECK_SLOT_WORKER_HOME";
    if let Some(home) = std::env::var_os(TEST_HOME) {
        return Some(home.into());
    }
    let home = tempfile::tempdir().unwrap();
    let thread = std::thread::current();
    let test = thread.name().expect("libtest names the test thread");
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(TEST_HOME, home.path())
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_CHECK_SLOTS", "1")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("the worker test finishes in time")
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test}: {stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    None
}
