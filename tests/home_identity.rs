//! A profile's identity depends on which Proofkin home its agent uses, not on how that home
//! is named (#1307). Every home here, the default one too, is a temporary folder, and every
//! key is kept in the test keyring, never the machine's. The tests serialize their changes
//! to the process's environment.

use std::ffi::OsString;
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use proofkin::profile::test_keyring;
use proofkin::service::check_identity;
use proofkin::shares::DATA_SHARE;
use proofkin::{Access, Agent, AgentConfig, EndpointId, Network, Profile, SecretKey, TrustedPeer};
use tempfile::TempDir;

static ENV: Mutex<()> = Mutex::new(());

/// The variable the default Proofkin home (`<it>/.proofkin`) is found from.
const USER_HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// Puts the default Proofkin home in a temporary user folder, leaves `PROOFKIN_HOME` unset
/// and keeps keyring secrets in an empty test keyring. Gives the default Proofkin home.
fn test_env() -> (MutexGuard<'static, ()>, TempDir, PathBuf) {
    let lock = ENV.lock().unwrap_or_else(PoisonError::into_inner);
    test_keyring::enable();
    test_keyring::clear();
    let user = tempfile::tempdir().unwrap();
    // SAFETY: all tests here hold the lock while changing or using the environment.
    unsafe {
        std::env::set_var(USER_HOME, user.path());
        for var in [
            "PROOFKIN_HOME",
            "P2PAGENTS_HOME",
            "PROOFKIN_SECRET_STORE",
            "P2PAGENTS_SECRET_STORE",
            "PROOFKIN_IDENTITY_FILE",
            "P2PAGENTS_IDENTITY_FILE",
        ] {
            std::env::remove_var(var);
        }
    }
    let default_home = user.path().join(".proofkin");
    (lock, user, default_home)
}

/// Sets `PROOFKIN_HOME` to `home`, or unsets it.
fn set_home(home: Option<&Path>) {
    // SAFETY: the caller holds the environment lock (see `test_env`).
    unsafe {
        match home {
            Some(home) => std::env::set_var("PROOFKIN_HOME", home),
            None => std::env::remove_var("PROOFKIN_HOME"),
        }
    }
}

/// `home` written with a separator at its end.
fn with_trailing_separator(home: &Path) -> PathBuf {
    let mut spelled = OsString::from(home);
    spelled.push(MAIN_SEPARATOR_STR);
    spelled.into()
}

fn hex(key: &SecretKey) -> String {
    data_encoding::HEXLOWER.encode(&key.to_bytes())
}

/// How the OS credential store shows the entry of `account` under `service`.
fn target(service: &str, account: &str) -> String {
    if cfg!(windows) {
        format!("{account}.{service}")
    } else {
        format!("{service} ({account})")
    }
}

/// Starts profile `name`'s agent as `proofkin --profile <name>` does, with the identity its
/// profile gives, on localhost, and gives its endpoint id once it's up.
fn start_agent(name: &str) -> anyhow::Result<EndpointId> {
    let profile = Profile::open(name)?;
    let key = profile.identity()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse()?);
        config.worktrees_dir = profile.dir.join("worktrees");
        let (agent, _events) = Agent::bind(config).await?;
        let id = agent.id();
        agent.shutdown().await;
        Ok::<_, anyhow::Error>(id)
    })
}

fn allow_a_peer(profile: &Profile) {
    std::fs::create_dir_all(&profile.dir).unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(TrustedPeer {
                name: "peer".into(),
                id: SecretKey::generate().public(),
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 0,
                access: Access::ReadOnly,
                shares: vec![DATA_SHARE.to_owned()],
                m365: None,
                own: false,
                github: None,
                agents: Vec::new(),
            });
            Ok(())
        })
        .unwrap();
}

#[test]
fn an_agent_started_with_its_default_home_named_keeps_the_endpoint_id_it_has_without_one() {
    let (_env, user, default_home) = test_env();
    let without_home = start_agent("boss").unwrap();
    set_home(Some(&default_home));
    assert_eq!(start_agent("boss").unwrap(), without_home);
    set_home(Some(&with_trailing_separator(&default_home)));
    assert_eq!(start_agent("boss").unwrap(), without_home);
    let named = format!("proofkin:{}", default_home.display());
    assert!(test_keyring::get("proofkin", "boss/identity").is_some());
    assert_eq!(
        test_keyring::get(&named, "boss/identity"),
        None,
        "naming the default home made no second key"
    );

    // A key a run naming the default home kept under that name is found, with or without
    // the name, and copied to the default home's service.
    let key = SecretKey::generate();
    test_keyring::set(&named, "ux/identity", &hex(&key));
    set_home(None);
    assert_eq!(start_agent("ux").unwrap(), key.public());
    assert_eq!(
        test_keyring::get("proofkin", "ux/identity"),
        Some(hex(&key))
    );
    set_home(Some(&default_home));
    assert_eq!(start_agent("ux").unwrap(), key.public());

    // Another home keeps the keys stored under its name.
    let other = user.path().join("other");
    let key = SecretKey::generate();
    let service = format!("proofkin:{}", other.display());
    test_keyring::set(&service, "boss/identity", &hex(&key));
    set_home(Some(&other));
    assert_eq!(start_agent("boss").unwrap(), key.public());
}

/// A key under an older service is copied to the current one only under the lock that a deletion
/// holds: a copy made after it would give the key to the next digital worker of that name.
#[test]
fn a_key_under_an_older_service_isnt_copied_while_its_profile_is_deleted() {
    let (_env, _user, default_home) = test_env();
    let mut worker = Profile::open("helper").unwrap();
    worker.config.owner = Some("boss".into());
    worker.save().unwrap();
    let key = hex(&SecretKey::generate());
    test_keyring::set("p2pagents", "helper/identity", &key);
    let copied = || test_keyring::get("proofkin", "helper/identity");

    // As a deletion in another process does.
    let lock = default_home.join("profiles").join(".helper.identity.lock");
    std::fs::write(&lock, "").unwrap();
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| worker.identity());
        std::thread::sleep(Duration::from_millis(500));
        let early = copied();
        test_keyring::clear();
        std::fs::remove_dir_all(&worker.dir).unwrap();
        std::fs::remove_file(&lock).unwrap();
        let asked = asked.join().unwrap();
        assert_eq!(early, None, "copied without the lock");
        let refused = asked.unwrap_err().to_string();
        assert_eq!(refused, "digital worker 'helper' was deleted");
    });
    assert_eq!(copied(), None, "the deleted key is back");

    // Without its settings, only its key says that a profile exists: asking that copies nothing.
    test_keyring::set("p2pagents", "helper/identity", &key);
    assert!(worker.exists().unwrap());
    assert_eq!(copied(), None, "copied without the lock");
    assert_eq!(hex(&worker.identity().unwrap()), key);
    assert_eq!(copied(), Some(key));
}

#[test]
fn an_agent_with_peers_but_no_key_refuses_to_start_naming_both_keyring_targets() {
    let (_env, _user, default_home) = test_env();
    set_home(Some(&default_home));
    allow_a_peer(&Profile::open("boss").unwrap());
    let error = format!("{:#}", start_agent("boss").unwrap_err());
    let named = format!("proofkin:{}", default_home.display());
    assert!(error.contains("'boss' has peers"), "{error}");
    let unnamed = format!("{} or ", target("proofkin", "boss/identity"));
    assert!(error.contains(&unnamed), "{error}");
    assert!(error.contains(&target(&named, "boss/identity")), "{error}");
    set_home(None);
    let error = format!("{:#}", start_agent("boss").unwrap_err());
    assert!(error.contains(&unnamed), "{error}");
    assert!(error.contains(&target(&named, "boss/identity")), "{error}");
    for service in ["proofkin", named.as_str()] {
        assert_eq!(
            test_keyring::get(service, "boss/identity"),
            None,
            "no new key"
        );
    }

    // Tasks or an invite mean a profile is in use too, and a digital worker of the profile
    // follows the same rule.
    let tasks = Profile::open("tasks").unwrap();
    std::fs::create_dir_all(&tasks.dir).unwrap();
    std::fs::write(tasks.tasks_path(), "[]").unwrap();
    let invited = Profile::open("invited").unwrap();
    std::fs::create_dir_all(&invited.dir).unwrap();
    std::fs::write(invited.dir.join("invite-ticket"), "ticket").unwrap();
    let mut worker = Profile::open("m365-reader").unwrap();
    worker.config.owner = Some("boss".into());
    worker.save().unwrap();
    allow_a_peer(&worker);
    for (name, used) in [
        ("tasks", "has tasks"),
        ("invited", "has an invite"),
        ("m365-reader", "has peers"),
    ] {
        let error = format!("{:#}", start_agent(name).unwrap_err());
        assert!(error.contains(used), "{error}");
        let account = format!("{name}/identity");
        assert!(error.contains(&target("proofkin", &account)), "{error}");
        assert_eq!(test_keyring::get("proofkin", &account), None);
    }

    // Only a new profile gets a new key.
    start_agent("newcomer").unwrap();
    assert!(test_keyring::get("proofkin", "newcomer/identity").is_some());
}

#[test]
fn service_install_refuses_a_service_that_would_start_the_profile_under_another_endpoint_id() {
    let (_env, user, _default_home) = test_env();
    // The service names the default home, and finds the key made without naming it.
    let boss = Profile::open("boss").unwrap();
    boss.save().unwrap();
    check_identity(&boss).unwrap();

    // Named with a separator at its end, another home is another keyring service than the
    // one under the name the service gives it.
    let other = user.path().join("other");
    set_home(Some(&with_trailing_separator(&other)));
    let worker = Profile::open("worker").unwrap();
    worker.save().unwrap();
    let here = worker.identity().unwrap().public();
    let error = format!("{:#}", check_identity(&worker).unwrap_err());
    assert!(error.contains("under a new identity"), "{error}");
    assert!(error.contains(&format!("not as {here}")), "{error}");
    let service = format!("proofkin:{}", other.display());
    assert_eq!(
        test_keyring::get(&service, "worker/identity"),
        None,
        "the check makes no key"
    );
    let there = SecretKey::generate();
    test_keyring::set(&service, "worker/identity", &hex(&there));
    let error = format!("{:#}", check_identity(&worker).unwrap_err());
    assert!(
        error.contains(&format!("as {}, not as {here}", there.public())),
        "{error}"
    );

    // Named as the service names it, it starts as `peers id` says.
    set_home(Some(&other));
    let worker = Profile::open("worker").unwrap();
    assert_eq!(worker.identity().unwrap().public(), there.public());
    check_identity(&worker).unwrap();
}
