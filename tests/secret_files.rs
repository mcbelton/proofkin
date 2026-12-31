//! The tests in this binary serialize changes to the process's environment.

use std::sync::{Mutex, MutexGuard};

use keyring::Entry;
use proofkin::profile::SecretStore;
use proofkin::{Profile, Provider, SecretKey};
use tempfile::TempDir;

static ENV: Mutex<()> = Mutex::new(());

fn test_home() -> (MutexGuard<'static, ()>, TempDir) {
    let lock = ENV.lock().unwrap();
    let home = tempfile::tempdir().unwrap();
    // SAFETY: all tests here hold this lock while changing or using these settings.
    unsafe {
        std::env::set_var("PROOFKIN_HOME", home.path());
        std::env::remove_var("P2PAGENTS_HOME");
        std::env::remove_var("PROOFKIN_SECRET_STORE");
        std::env::remove_var("P2PAGENTS_SECRET_STORE");
        std::env::remove_var("PROOFKIN_IDENTITY_FILE");
        std::env::remove_var("P2PAGENTS_IDENTITY_FILE");
    }
    (lock, home)
}

/// Writes `text` to `path` readable by its owner alone, as `chmod 600` leaves it.
fn write_owner_only(path: &std::path::Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn a_mounted_identity_file_is_the_agents_identity_and_nothing_is_stored() {
    let (_env, home) = test_home();
    // SAFETY: the test holds the environment lock.
    unsafe { std::env::set_var("PROOFKIN_SECRET_STORE", "file") };
    let key = SecretKey::generate();
    let mounted = home.path().join("proofkin_identity");
    write_owner_only(
        &mounted,
        &format!("{}\n", data_encoding::HEXLOWER.encode(&key.to_bytes())),
    );
    // SAFETY: the test holds the environment lock.
    unsafe { std::env::set_var("PROOFKIN_IDENTITY_FILE", &mounted) };

    let boss = Profile::open("boss").unwrap();
    assert_eq!(boss.identity_file(), Some(mounted.clone()));
    assert_eq!(boss.identity().unwrap().public(), key.public());
    assert_eq!(boss.identity().unwrap().public(), key.public(), "stable");
    assert!(
        !boss.dir.join("secrets/identity").exists(),
        "the key stays in the mounted file only"
    );
    // The same 64 hex digits in upper case, as some tools print them.
    write_owner_only(&mounted, &data_encoding::HEXUPPER.encode(&key.to_bytes()));
    assert_eq!(boss.identity().unwrap().public(), key.public());

    // A digital worker the boss hires keeps an identity of its own.
    let mut worker = Profile::open("boss-worker").unwrap();
    worker.config.owner = Some("boss".to_owned());
    worker.save().unwrap();
    let worker = worker.reload().unwrap();
    assert_eq!(worker.identity_file(), None);
    assert_ne!(worker.identity().unwrap().public(), key.public());
    assert!(worker.dir.join("secrets/identity").is_file());

    // A missing file is an error, never a new identity in its place.
    std::fs::remove_file(&mounted).unwrap();
    let error = format!("{:#}", boss.identity().unwrap_err());
    assert!(error.contains("PROOFKIN_IDENTITY_FILE"), "{error}");
    assert!(!boss.dir.join("secrets/identity").exists());
    std::fs::create_dir(&mounted).unwrap();
    let error = format!("{:#}", boss.identity().unwrap_err());
    assert!(error.contains("is not a file"), "{error}");
    // SAFETY: the test holds the environment lock.
    unsafe { std::env::remove_var("PROOFKIN_IDENTITY_FILE") };
}

#[test]
fn an_identity_file_that_is_not_a_key_is_refused_without_showing_its_text() {
    let (_env, home) = test_home();
    let mounted = home.path().join("proofkin_identity");
    let key = data_encoding::HEXLOWER.encode(&SecretKey::generate().to_bytes());
    let too_long = format!("{key}00");
    for text in [&key[..62], too_long.as_str(), "ghp_notakey-but-a-secret"] {
        write_owner_only(&mounted, text);
        let error = format!(
            "{:#}",
            proofkin::profile::read_identity_file(&mounted).unwrap_err()
        );
        assert!(error.contains("doesn't hold an identity key"), "{error}");
        assert!(
            !error.contains(text),
            "the error shows the file's text: {error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_identity_file_readable_by_others_is_refused_without_showing_the_key() {
    use std::os::unix::fs::PermissionsExt;

    let (_env, home) = test_home();
    let mounted = home.path().join("proofkin_identity");
    let key = SecretKey::generate();
    let hex = data_encoding::HEXLOWER.encode(&key.to_bytes());
    write_owner_only(&mounted, &hex);
    for mode in [0o400, 0o600] {
        std::fs::set_permissions(&mounted, std::fs::Permissions::from_mode(mode)).unwrap();
        let read = proofkin::profile::read_identity_file(&mounted).unwrap();
        assert_eq!(read.public(), key.public(), "mode {mode:o}");
    }
    for mode in [0o644, 0o640, 0o604, 0o620, 0o660] {
        std::fs::set_permissions(&mounted, std::fs::Permissions::from_mode(mode)).unwrap();
        let error = format!(
            "{:#}",
            proofkin::profile::read_identity_file(&mounted).unwrap_err()
        );
        assert!(error.contains("is readable by others"), "{error}");
        assert!(error.contains(&format!("mode {mode:03o}")), "{error}");
        assert!(error.contains("chmod 600"), "{error}");
        assert!(!error.contains(&hex), "the error shows the key: {error}");
    }

    // An agent's profile refuses it the same way, and makes no identity of its own.
    // SAFETY: the test holds the environment lock.
    unsafe {
        std::env::set_var("PROOFKIN_SECRET_STORE", "file");
        std::env::set_var("PROOFKIN_IDENTITY_FILE", &mounted);
    }
    let boss = Profile::open("boss").unwrap();
    let error = format!("{:#}", boss.identity().unwrap_err());
    assert!(error.contains("is readable by others"), "{error}");
    assert!(!boss.dir.join("secrets/identity").exists());
    // SAFETY: the test holds the environment lock.
    unsafe { std::env::remove_var("PROOFKIN_IDENTITY_FILE") };
}

fn unique_name() -> String {
    format!("proofkin-secret-test-{}", uuid::Uuid::new_v4().simple())
}

struct TestProfile(Profile);

impl Drop for TestProfile {
    fn drop(&mut self) {
        let _ = self.0.delete_identity();
        let _ = self.0.delete_secret(Provider::Claude);
    }
}

struct TestEntry(Entry);

impl Drop for TestEntry {
    fn drop(&mut self) {
        let _ = self.0.delete_credential();
    }
}

#[test]
fn file_secret_store_keeps_identity_and_tokens_in_the_profile() {
    let (_env, home) = test_home();
    // SAFETY: the test holds the environment lock.
    // The settings' names from before the rename still apply, when the new names are unset.
    unsafe {
        std::env::remove_var("PROOFKIN_HOME");
        std::env::set_var("P2PAGENTS_HOME", home.path());
        std::env::set_var("P2PAGENTS_SECRET_STORE", "file");
    }

    let profile = Profile::open("alice").unwrap();
    assert_eq!(SecretStore::for_profile(&profile), SecretStore::Files);
    let id = profile.identity().unwrap().public();
    assert_eq!(
        profile.identity().unwrap().public(),
        id,
        "identity is stable"
    );
    let key_file = home.path().join("profiles/alice/secrets/identity");
    assert!(key_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    assert!(profile.secret(Provider::Claude).is_err());
    profile.set_secret(Provider::Claude, "sk-test").unwrap();
    assert_eq!(profile.secret(Provider::Claude).unwrap(), "sk-test");
    profile.delete_secret(Provider::Claude).unwrap();
    assert!(profile.secret(Provider::Claude).is_err());

    // The integration token for other agents is a secret like these, gone with the profile.
    assert_eq!(profile.integration_token().unwrap(), None);
    let token = profile.new_integration_token().unwrap();
    assert_eq!(profile.integration_token().unwrap(), Some(token.clone()));
    assert_ne!(profile.new_integration_token().unwrap(), token, "a new one");
    assert!(
        home.path()
            .join("profiles/alice/secrets/integration-token")
            .is_file()
    );

    profile.delete().unwrap();
    assert!(!home.path().join("profiles/alice").exists());
    assert_ne!(
        Profile::open("alice").unwrap().identity().unwrap().public(),
        id,
        "deleted identity is gone"
    );
}

#[test]
fn same_named_profiles_in_other_folders_keep_their_own_secrets() {
    let (_env, _home) = test_home();
    let other = tempfile::tempdir().unwrap();
    let third = tempfile::tempdir().unwrap();
    let name = unique_name();
    let default = TestProfile(Profile::open(&name).unwrap());
    let default = &default.0;
    default.save().unwrap();
    let default_id = default.identity().unwrap().public();
    default.set_secret(Provider::Claude, "default-key").unwrap();

    let other = Profile::open_in(other.path(), &name).unwrap();
    let third = Profile::open_in(third.path(), &name).unwrap();
    let other_id = other.identity().unwrap().public();
    let third_id = third.identity().unwrap().public();
    assert_ne!(other_id, default_id);
    assert_ne!(third_id, default_id);
    assert_ne!(third_id, other_id);
    assert!(other.dir.join("secrets/identity").is_file());
    assert!(third.dir.join("secrets/identity").is_file());

    assert!(other.secret(Provider::Claude).is_err());
    other.set_secret(Provider::Claude, "other-key").unwrap();
    assert_eq!(other.secret(Provider::Claude).unwrap(), "other-key");
    let secret_file = other.dir.join("secrets/claude");
    assert_eq!(std::fs::read_to_string(&secret_file).unwrap(), "other-key");
    assert_eq!(default.secret(Provider::Claude).unwrap(), "default-key");
    other.delete_secret(Provider::Claude).unwrap();
    assert!(!secret_file.exists());
    assert!(other.secret(Provider::Claude).is_err());
    assert_eq!(default.secret(Provider::Claude).unwrap(), "default-key");
    assert_eq!(default.identity().unwrap().public(), default_id);
}

#[test]
fn a_default_profile_reads_its_identity_from_the_existing_keyring_service() {
    let (_env, home) = test_home();
    if Entry::store_status().is_err() {
        return;
    }
    let name = unique_name();
    let user = format!("{name}/identity");
    let root = home.path().display();
    let current = TestEntry(Entry::new(&format!("proofkin:{root}"), &user).unwrap());
    let legacy = TestEntry(Entry::new(&format!("p2pagents:{root}"), &user).unwrap());
    let key = SecretKey::generate();
    let encoded = data_encoding::HEXLOWER.encode(&key.to_bytes());
    legacy.0.set_password(&encoded).unwrap();
    let profile = TestProfile(Profile::open(&name).unwrap());
    assert_eq!(profile.0.identity().unwrap().public(), key.public());
    assert_eq!(current.0.get_password().unwrap(), encoded);
    legacy.0.delete_credential().unwrap();
    assert_eq!(profile.0.identity().unwrap().public(), key.public());
    assert!(!profile.0.dir.join("secrets/identity").exists());
}

#[test]
fn forced_keyring_is_namespaced_by_the_other_profiles_folder() {
    let (_env, home) = test_home();
    if Entry::store_status().is_err() {
        return;
    }
    // SAFETY: the test holds the environment lock.
    unsafe { std::env::set_var("PROOFKIN_SECRET_STORE", "keyring") };
    let name = unique_name();
    let default = TestProfile(Profile::open(&name).unwrap());
    // Opening directly in PROOFKIN_HOME must not use the service of its profiles/ folder.
    let first = TestProfile(Profile::open_in(home.path(), &name).unwrap());
    let second = TestProfile(Profile::open_in(&home.path().join("other"), &name).unwrap());
    let profiles = [
        (&default.0, "default"),
        (&first.0, "first"),
        (&second.0, "second"),
    ];
    for (profile, value) in profiles {
        profile.set_secret(Provider::Claude, value).unwrap();
        profile.save().unwrap();
    }
    for (profile, value) in profiles {
        assert_eq!(profile.secret(Provider::Claude).unwrap(), value);
        assert!(!profile.dir.join("secrets/claude").exists());
        profile.delete_secret(Provider::Claude).unwrap();
    }
}
