//! Where an overridable setting's value comes from (#2622, `docs/ux-guidelines.md` › Settings):
//! its default, set at its own level (a repository, a peer, a folder, a handler or this agent),
//! or inherited from a named setting above it, such as Where CI's checks run. Each setting
//! the web UI can override is served with its [`Origin`]: what it would fall back to, which
//! its Reset gives it, and whether it is modified (differs from that).
//!
//! The settings with an origin:
//!
//! - each Inbox handler's action policies (see
//!   [`crate::inbox::actions::handlers::Handler::policy_origins`]): the policy for other
//!   repositories against its default, and each repository's own against that policy;
//! - each allowlist entry's grant (see [`peer_origins`]): its tasks an hour, access, folders and
//!   upgrade and control grants, against what a new entry of its kind gets;
//! - where a folder's checks that its pull request CI also runs go (see
//!   [`crate::profile::ProfileConfig::plan_checks_origin`]): the folder's own, else inherited
//!   from Where CI's checks run, whose own origin is against its default;
//! - each of a repository's settings for messages that ask code owners for approval (see
//!   [`crate::approval_messages::settings::RepoMessages::origins`]), against its default.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::llm::Access;
use crate::trust::{DefaultGrant, TrustedPeer};

/// Where a setting's value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Nothing set it: it is the default.
    Default,
    /// It is set at its own level.
    Set,
    /// Nothing set it here: it takes the value of the setting above it.
    Inherited,
}

/// The level a setting is set at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Repository,
    Peer,
    Folder,
    Handler,
    Agent,
}

impl Level {
    /// Its name, as the API says it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Peer => "peer",
            Self::Folder => "folder",
            Self::Handler => "handler",
            Self::Agent => "agent",
        }
    }
}

/// What a setting falls back to without its own value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parent {
    /// Its default.
    Default,
    /// The setting named so, as the page names it ("Where CI's checks run").
    Setting(String),
}

/// Where a setting's value comes from, as the web UI's API answers it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Origin {
    /// Its value now.
    pub value: Value,
    pub source: Source,
    /// For [`Source::Set`]: the level it is set at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// The setting it falls back to, when that is another setting rather than its default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The value it falls back to without its own: what its Reset gives it.
    pub fallback: Value,
    /// Whether its value differs from [`Self::fallback`].
    pub modified: bool,
    /// In words: "Default: ask", "Set for this repository" or "Inherited from Where CI's checks
    /// run".
    pub shown: String,
}

impl Origin {
    /// The origin of `value`, set at `set_at` when it has a value of its own there, else
    /// taking `fallback` from `parent`.
    pub fn of(
        value: impl Serialize,
        fallback: impl Serialize,
        set_at: Option<Level>,
        parent: Parent,
    ) -> Self {
        let value = json!(value);
        let fallback = json!(fallback);
        let from = match &parent {
            Parent::Default => None,
            Parent::Setting(name) => Some(name.clone()),
        };
        let (source, shown) = match (set_at, &from) {
            (Some(level), _) => (Source::Set, format!("Set for this {}", level.name())),
            (None, None) => (Source::Default, format!("Default: {}", words(&fallback))),
            (None, Some(name)) => (Source::Inherited, format!("Inherited from {name}")),
        };
        Self {
            modified: set_at.is_some() && value != fallback,
            value,
            source,
            level: set_at,
            from,
            fallback,
            shown,
        }
    }

    /// The origin of `value`, a setting kept as a value even where nobody set it, against its
    /// `default`: set at `level` when it differs from it.
    pub fn against_default(value: impl Serialize, default: impl Serialize, level: Level) -> Self {
        let (value, default) = (json!(value), json!(default));
        let set_at = (value != default).then_some(level);
        Self::of(value, default, set_at, Parent::Default)
    }
}

/// A value in words: a text as it is, a list joined by commas ("none" when empty), a switch on
/// or off.
fn words(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "on".to_owned(),
        Value::Bool(false) => "off".to_owned(),
        Value::Array(items) if items.is_empty() => "none".to_owned(),
        Value::Array(items) => items.iter().map(words).collect::<Vec<_>>().join(", "),
        Value::Null => "none".to_owned(),
        other => other.to_string(),
    }
}

/// A setting of an allowlist entry that has a default for its kind of peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerSetting {
    TasksPerHour,
    Access,
    Shares,
    CanUpgrade,
    CanControl,
}

impl PeerSetting {
    pub const ALL: [Self; 5] = [
        Self::TasksPerHour,
        Self::Access,
        Self::Shares,
        Self::CanUpgrade,
        Self::CanControl,
    ];

    /// Its name, as the API and the allowlist's entries name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::TasksPerHour => "tasks_per_hour",
            Self::Access => "access",
            Self::Shares => "shares",
            Self::CanUpgrade => "can_upgrade",
            Self::CanControl => "can_control",
        }
    }

    /// What `peer`, another person's when `other_person`, gets for it unless its owner
    /// chooses otherwise, as a new entry does (see [`DefaultGrant`]): access is read-only for a
    /// peer that may not delegate tasks, whatever it is.
    pub fn default_for(self, peer: &TrustedPeer, other_person: bool) -> Value {
        match self {
            Self::TasksPerHour => {
                json!(DefaultGrant::for_entry(other_person, peer.own).tasks_per_hour)
            }
            Self::Access if peer.can_delegate => json!(DefaultGrant::for_peer(other_person).access),
            Self::Access => json!(Access::ReadOnly),
            Self::Shares => json!([crate::shares::DATA_SHARE]),
            Self::CanUpgrade | Self::CanControl => json!(false),
        }
    }

    /// Gives it to `peer`, another person's when `other_person`, as its default (see
    /// [`Self::default_for`]).
    pub fn reset(self, peer: &mut TrustedPeer, other_person: bool) {
        let grant = DefaultGrant::for_entry(other_person, peer.own);
        match self {
            Self::TasksPerHour => peer.tasks_per_hour = grant.tasks_per_hour,
            Self::Access if peer.can_delegate => peer.access = grant.access,
            Self::Access => peer.access = Access::ReadOnly,
            Self::Shares => peer.shares = vec![crate::shares::DATA_SHARE.to_owned()],
            Self::CanUpgrade => peer.can_upgrade = false,
            Self::CanControl => peer.can_control = false,
        }
    }
}

/// Where each of an allowlist entry's settings with a default comes from (see
/// [`PeerSetting`]), by its name: `peer`, another person's when `other_person`, whose upgrade
/// and control grants are `can_upgrade` and `can_control` as this agent has them now.
pub fn peer_origins(
    peer: &TrustedPeer,
    other_person: bool,
    can_upgrade: bool,
    can_control: bool,
) -> Value {
    let origins: serde_json::Map<String, Value> = PeerSetting::ALL
        .into_iter()
        .map(|setting| {
            let value = match setting {
                PeerSetting::TasksPerHour => json!(peer.tasks_per_hour),
                PeerSetting::Access => json!(peer.access),
                PeerSetting::Shares => json!(peer.shares),
                PeerSetting::CanUpgrade => json!(can_upgrade),
                PeerSetting::CanControl => json!(can_control),
            };
            let default = setting.default_for(peer, other_person);
            let origin = Origin::against_default(value, default, Level::Peer);
            (setting.name().to_owned(), json!(origin))
        })
        .collect();
    Value::Object(origins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::{DEFAULT_TASKS_PER_HOUR, OTHER_PERSON_TASKS_PER_HOUR, OWN_TASKS_PER_HOUR};

    fn peer(own: bool) -> TrustedPeer {
        TrustedPeer {
            name: "laptop".into(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: DefaultGrant::for_entry(false, own).tasks_per_hour,
            access: Access::ReadOnly,
            shares: vec![crate::shares::DATA_SHARE.to_owned()],
            m365: None,
            own,
            github: None,
            agents: Vec::new(),
        }
    }

    #[test]
    fn a_value_says_whether_it_is_the_default_set_here_or_inherited_and_if_it_is_modified() {
        let default = Origin::of("ask", "ask", None, Parent::Default);
        assert_eq!(default.source, Source::Default);
        assert_eq!(default.shown, "Default: ask");
        assert!(!default.modified);

        let set = Origin::of("auto", "ask", Some(Level::Repository), Parent::Default);
        assert_eq!(set.source, Source::Set);
        assert_eq!(set.level, Some(Level::Repository));
        assert_eq!(set.shown, "Set for this repository");
        assert_eq!(set.fallback, json!("ask"));
        assert!(set.modified);

        // Set to what it would inherit anyway: its own, but not modified.
        let parent = Parent::Setting("Where CI's checks run".into());
        let same = Origin::of("ci", "ci", Some(Level::Folder), parent.clone());
        assert_eq!(same.source, Source::Set);
        assert!(!same.modified);

        let inherited = Origin::of("ci", "ci", None, parent);
        assert_eq!(inherited.source, Source::Inherited);
        assert_eq!(inherited.from.as_deref(), Some("Where CI's checks run"));
        assert_eq!(inherited.shown, "Inherited from Where CI's checks run");
        assert!(!inherited.modified);

        let json = json!(inherited);
        assert_eq!(json["source"], "inherited");
        assert!(json.get("level").is_none(), "{json}");
        assert_eq!(json!(set)["level"], "repository");
        assert_eq!(
            Origin::of(
                Vec::<String>::new(),
                Vec::<String>::new(),
                None,
                Parent::Default
            )
            .shown,
            "Default: none"
        );
    }

    #[test]
    fn an_allowlist_entry_says_which_grants_its_owner_set_and_reset_gives_their_defaults() {
        let mut own = peer(true);
        let origins = peer_origins(&own, false, false, false);
        for setting in PeerSetting::ALL {
            let origin = &origins[setting.name()];
            assert_eq!(origin["source"], "default", "{setting:?}: {origins}");
            assert_eq!(origin["modified"], false, "{setting:?}");
        }
        assert_eq!(
            origins["tasks_per_hour"]["shown"],
            format!("Default: {OWN_TASKS_PER_HOUR}")
        );

        own.tasks_per_hour = 3;
        own.access = Access::Full;
        own.shares.push("app".into());
        own.can_control = true;
        let origins = peer_origins(&own, false, false, true);
        for setting in [
            PeerSetting::TasksPerHour,
            PeerSetting::Access,
            PeerSetting::Shares,
            PeerSetting::CanControl,
        ] {
            let origin = &origins[setting.name()];
            assert_eq!(origin["source"], "set", "{setting:?}: {origins}");
            assert_eq!(origin["level"], "peer", "{setting:?}");
            assert_eq!(origin["shown"], "Set for this peer", "{setting:?}");
            assert_eq!(origin["modified"], true, "{setting:?}");
        }
        assert_eq!(origins["tasks_per_hour"]["fallback"], OWN_TASKS_PER_HOUR);
        assert_eq!(origins["access"]["fallback"], "read-only");
        assert_eq!(origins["shares"]["fallback"], json!(["data"]));
        assert_eq!(origins["can_upgrade"]["source"], "default");

        for setting in PeerSetting::ALL {
            setting.reset(&mut own, false);
        }
        assert_eq!(own.tasks_per_hour, OWN_TASKS_PER_HOUR);
        assert_eq!(own.access, Access::ReadOnly);
        assert_eq!(own.shares, ["data"]);
        assert!(!own.can_control && !own.can_upgrade);
        let origins = peer_origins(&own, false, false, false);
        assert!(
            PeerSetting::ALL
                .iter()
                .all(|s| origins[s.name()]["source"] == "default"),
            "{origins}"
        );
    }

    #[test]
    fn another_persons_peer_falls_back_to_least_privilege_and_one_not_delegating_to_read_only() {
        let mut other = peer(false);
        other.tasks_per_hour = DEFAULT_TASKS_PER_HOUR;
        other.access = Access::WorkspaceWrite;
        let origins = peer_origins(&other, true, false, false);
        // More tasks an hour than another person's peer gets by default.
        assert_eq!(origins["tasks_per_hour"]["source"], "set");
        assert_eq!(
            origins["tasks_per_hour"]["fallback"],
            OTHER_PERSON_TASKS_PER_HOUR
        );
        assert_eq!(origins["access"]["source"], "default", "{origins}");
        PeerSetting::TasksPerHour.reset(&mut other, true);
        assert_eq!(other.tasks_per_hour, OTHER_PERSON_TASKS_PER_HOUR);

        // A peer that may not delegate has read-only access whatever it is.
        other.can_delegate = false;
        other.access = Access::Full;
        let origins = peer_origins(&other, true, false, false);
        assert_eq!(origins["access"]["fallback"], "read-only");
        PeerSetting::Access.reset(&mut other, true);
        assert_eq!(other.access, Access::ReadOnly);
    }
}
