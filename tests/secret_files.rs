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
    }
    (lock, home)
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
