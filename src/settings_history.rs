//! The history of changes to a profile's settings (#2622): its Inbox handlers' policies, its
//! stand-in's instructions, chat memory, its allowlist, its repositories' messages to code
//! owners and who those are. Each change says who made it, when, from where (the web UI, the
//! CLI, a peer or Proofkin on its own) and the setting's value before and after. Each setting
//! keeps its last [`KEEP`] changes; the 21st drops the oldest.
//!
//! The stores record their own changes as they save them, still holding their own lock, so
//! two changes to one setting are recorded in the order they were made. A change can be
//! restored (see [`History::restorable`]): its setting gets the value it had before, but only
//! while it still holds the value that change set, and the restore is a change of its own.
//!
//! The history is kept in [`FILE`] in the profile's folder, readable by the owner only. A
//! history that can't be saved never undoes the change it records: that change is saved
//! already, so the failure is only logged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The history's file in the profile's folder.
pub const FILE: &str = "settings-history.json";
/// How many changes each setting keeps.
pub const KEEP: usize = 20;

/// A setting's values, by its key (see [`History`]): a setting missing from the map, or
/// `null` in it, is not set (the handler, the peer or the place isn't there).
pub type Values = BTreeMap<String, Value>;

/// Who made a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum By {
    /// The profile's owner.
    Owner,
    /// An allowlisted peer, by the name the allowlist gives it.
    Peer { name: String },
    /// Proofkin on its own, as a migration, a setup or a check does.
    Proofkin,
}

impl By {
    /// Who, as the web UI says it: "you", the peer's name, or "Proofkin".
    pub fn shown(&self) -> String {
        match self {
            Self::Owner => "you".to_owned(),
            Self::Peer { name } => name.clone(),
            Self::Proofkin => "Proofkin".to_owned(),
        }
    }
}

/// Where a change came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    WebUi,
    Cli,
    Peer,
    Automatic,
}

impl Via {
    /// Where, as the web UI says it.
    pub fn shown(self) -> &'static str {
        match self {
            Self::WebUi => "web UI",
            Self::Cli => "CLI",
            Self::Peer => "peer",
            Self::Automatic => "automatic",
        }
    }
}

/// Who makes a change and from where, as a store records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub by: By,
    pub via: Via,
    /// The change this one restores, if it is a restore.
    pub restores: Option<u64>,
}

impl Origin {
    /// The owner, in the web UI.
    pub fn web_ui() -> Self {
        Self::new(By::Owner, Via::WebUi)
    }

    /// The owner, with a `proofkin` command.
    pub fn cli() -> Self {
        Self::new(By::Owner, Via::Cli)
    }

    /// The allowlisted peer `name`, through what it sent.
    pub fn peer(name: &str) -> Self {
        Self::new(
            By::Peer {
                name: name.to_owned(),
            },
            Via::Peer,
        )
    }

    /// Proofkin on its own.
    pub fn automatic() -> Self {
        Self::new(By::Proofkin, Via::Automatic)
    }

    /// This origin, restoring the change `id`.
    pub fn restoring(self, id: u64) -> Self {
        Self {
            restores: Some(id),
            ..self
        }
    }

    fn new(by: By, via: Via) -> Self {
        Self {
            by,
            via,
            restores: None,
        }
    }
}

/// A change to one setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Its number, unique in the profile's history.
    pub id: u64,
    /// When it was made, in ms since the Unix epoch.
    pub at_ms: u64,
    pub by: By,
    pub via: Via,
    /// The setting's value before; `null`: not set.
    pub before: Value,
    /// The setting's value after; `null`: not set.
    pub after: Value,
    /// The change it restored, if it was a restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restores: Option<u64>,
}

/// Why a change can't be restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotRestorable {
    /// The setting has no such change: the history never had it, or dropped it.
    Unknown { setting: String, id: u64 },
    /// The setting was changed again since, by `later`, or (`later` None) holds another value
    /// than the change set, changed where the history doesn't see it.
    ChangedSince { later: Option<Box<Change>> },
    /// The store refused it, for this reason.
    Refused(String),
}

impl std::fmt::Display for NotRestorable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { setting, id } => write!(
                f,
                "the history of {setting} has no change {id}: it keeps the last {KEEP} changes \
                 of each setting"
            ),
            Self::ChangedSince { later: Some(later) } => write!(
                f,
                "it was changed again since, by {} ({}): restore that change first",
                later.by.shown(),
                later.via.shown()
            ),
            Self::ChangedSince { later: None } => f.write_str(
                "the setting holds another value than this change set: it was changed since",
            ),
            Self::Refused(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for NotRestorable {}

/// A profile's history of changes to its settings, each setting's oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    /// The number the next change gets.
    #[serde(default)]
    pub next: u64,
    /// Each setting's changes, by its key: `standin.FIELD` and `standin.brief.PLACE` for the
    /// stand-in, `handler.KIND.policies` for an Inbox handler, `peer.ID` for an allowlisted
    /// peer, `chat.FIELD` for chat memory, `approval_messages.HOST/SLUG.FIELD` for a
    /// repository's messages to code owners, `approval_people.HOST/LOGIN` for who a code owner
    /// is.
    #[serde(default)]
    pub settings: BTreeMap<String, Vec<Change>>,
}

impl History {
    /// Where the profile whose folder is `dir` keeps it.
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(FILE)
    }

    /// The history at `path`: empty when there is none.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// `setting`'s changes, oldest first.
    pub fn changes(&self, setting: &str) -> &[Change] {
        self.settings.get(setting).map_or(&[], Vec::as_slice)
    }

    /// Adds a change of `setting` from `before` to `after` by `origin` at `at_ms`, dropping
    /// its oldest past [`KEEP`]; gives its number.
    pub fn add(
        &mut self,
        setting: &str,
        origin: &Origin,
        before: Value,
        after: Value,
        at_ms: u64,
    ) -> u64 {
        let id = self.next.max(1);
        self.next = id + 1;
        let changes = self.settings.entry(setting.to_owned()).or_default();
        changes.push(Change {
            id,
            at_ms,
            by: origin.by.clone(),
            via: origin.via,
            before,
            after,
            restores: origin.restores,
        });
        let over = changes.len().saturating_sub(KEEP);
        changes.drain(..over);
        id
    }

    /// The change `id` of `setting`, if restoring it may set its value before back now that
    /// the setting holds `current`: only while the setting holds the value it set, with no
    /// change since.
    pub fn restorable(
        &self,
        setting: &str,
        id: u64,
        current: &Value,
    ) -> std::result::Result<&Change, NotRestorable> {
        let changes = self.changes(setting);
        let Some(at) = changes.iter().position(|c| c.id == id) else {
            return Err(NotRestorable::Unknown {
                setting: setting.to_owned(),
                id,
            });
        };
        if let Some(later) = changes.get(at + 1..).and_then(|later| later.last()) {
            return Err(NotRestorable::ChangedSince {
                later: Some(Box::new(later.clone())),
            });
        }
        let change = &changes[at];
        if change.after != *current {
            return Err(NotRestorable::ChangedSince { later: None });
        }
        Ok(change)
    }

    /// The history as the web UI's API answers it: each setting (only `only`, if given) with
    /// what it is and its changes, newest first, each with whether it can be restored now that
    /// the settings hold `current`, and why not.
    pub fn to_json(&self, current: &Values, only: Option<&str>) -> Value {
        self.to_json_checked(current, only, |_, _| None)
    }

    /// [`History::to_json`], where `refused` says why a change of a setting that still holds
    /// can't be restored all the same, as its store would refuse it.
    pub fn to_json_checked(
        &self,
        current: &Values,
        only: Option<&str>,
        refused: impl Fn(&str, &Change) -> Option<String>,
    ) -> Value {
        let settings: Vec<Value> = self
            .settings
            .iter()
            .filter(|(setting, _)| only.is_none_or(|only| only == setting.as_str()))
            .map(|(setting, changes)| {
                let now = current.get(setting).unwrap_or(&Value::Null);
                let listed: Vec<Value> = changes
                    .iter()
                    .rev()
                    .map(|change| {
                        let why_not = match self.restorable(setting, change.id, now) {
                            Ok(change) => refused(setting, change),
                            Err(why) => Some(why.to_string()),
                        };
                        json!({
                            "id": change.id,
                            "at_ms": change.at_ms,
                            "by": change.by,
                            "by_shown": change.by.shown(),
                            "via": change.via,
                            "via_shown": change.via.shown(),
                            "before": change.before,
                            "after": change.after,
                            "restores": change.restores,
                            "restorable": why_not.is_none(),
                            "why_not": why_not,
                        })
                    })
                    .collect();
                json!({
                    "setting": setting,
                    "label": label(setting, changes),
                    "changes": listed,
                })
            })
            .collect();
        json!({ "keep": KEEP, "settings": settings })
    }
}

/// What `setting` is, as the web UI names it: "Stand-in: away message", "Inbox handler
/// deploy: policies", "Allowlist: laptop".
fn label(setting: &str, changes: &[Change]) -> String {
    if setting == "chat.memory_chars" {
        return "Chat: memory size limit".into();
    }
    if setting == "chat.memory_model" {
        return "Chat: memory model".into();
    }
    if let Some(field) = setting.strip_prefix("standin.brief.") {
        let (kind, place) = field.split_once('.').unwrap_or((field, ""));
        return format!("Stand-in: brief for {kind} {place}");
    }
    if let Some(field) = setting.strip_prefix("standin.") {
        return format!("Stand-in: {}", field.replace('_', " "));
    }
    if let Some(kind) = setting
        .strip_prefix("handler.")
        .and_then(|rest| rest.strip_suffix(".policies"))
    {
        return format!("Inbox handler {kind}: policies");
    }
    if let Some((repo, field)) = setting
        .strip_prefix("approval_messages.")
        .and_then(|rest| rest.rsplit_once('.'))
    {
        // As the web UI names each value.
        let field = match field {
            "on" => "on or off",
            "mention_channel" => "mention the whole channel",
            "mail" => "also by mail",
            "remind" => "reminder",
            "working_hours" => "working hours",
            field => field,
        };
        return format!("Messages to code owners of {repo}: {field}");
    }
    if let Some((host, login)) = setting
        .strip_prefix("approval_people.")
        .and_then(|rest| rest.split_once('/'))
    {
        return format!("Code owner {login} on {host}");
    }
    if let Some(id) = setting.strip_prefix("peer.") {
        let named = changes
            .iter()
            .rev()
            .flat_map(|c| [&c.after, &c.before])
            .find_map(|value| value.get("name").and_then(Value::as_str));
        return match named {
            Some(name) => format!("Allowlist: {name}"),
            None => format!("Allowlist: {}", id.get(..10).unwrap_or(id)),
        };
    }
    setting.to_owned()
}

/// Records each setting whose value `after` differs from `before` as changed by `origin`, in
/// the history of the profile whose folder is `dir`, now. Nothing to record touches nothing.
/// Call it after the change is saved, holding the store's lock. A history that can't be saved
/// is logged: the change stays.
pub fn record(dir: &Path, origin: &Origin, before: &Values, after: &Values) {
    if let Err(e) = try_record(dir, origin, before, after, now_ms()) {
        eprintln!("could not record a settings change in its history: {e:#}");
    }
}

/// Deletes `field` for good from the values that the changes of `setting` hold, in the history
/// of the profile whose folder is `dir`, or with no field, the setting's whole history. Unlike
/// [`record`], a failure is the caller's to tell: what was to be deleted is still there.
pub fn forget(dir: &Path, setting: &str, field: Option<&str>) -> Result<()> {
    let path = History::path(dir);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut history = History::load(&path)?;
    let Some(field) = field else {
        if history.settings.remove(setting).is_some() {
            history.save(&path)?;
        }
        return Ok(());
    };
    let mut found = false;
    for change in history.settings.get_mut(setting).into_iter().flatten() {
        for value in [&mut change.before, &mut change.after] {
            if let Some(value) = value.as_object_mut() {
                found |= value.remove(field).is_some();
            }
        }
    }
    if found {
        history.save(&path)?;
    }
    Ok(())
}

fn try_record(
    dir: &Path,
    origin: &Origin,
    before: &Values,
    after: &Values,
    at_ms: u64,
) -> Result<()> {
    let null = Value::Null;
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    let changed: Vec<(&String, &Value, &Value)> = keys
        .into_iter()
        .map(|key| {
            let was = before.get(key).unwrap_or(&null);
            let is = after.get(key).unwrap_or(&null);
            (key, was, is)
        })
        .filter(|(_, was, is)| was != is)
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let path = History::path(dir);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut history = History::load(&path)?;
    for (key, was, is) in changed {
        history.add(key, origin, was.clone(), is.clone(), at_ms);
    }
    history.save(&path)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, Value)]) -> Values {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    /// A change is recorded with who made it, when, from where, and the value before and
    /// after; settings that didn't change aren't, and a change of nothing writes no file.
    #[test]
    fn a_change_is_recorded_with_who_when_where_and_both_values() {
        let dir = tempfile::tempdir().unwrap();
        let before = values(&[
            ("standin.label", json!("Old")),
            ("standin.away", json!("auto")),
        ]);
        try_record(dir.path(), &Origin::cli(), &before, &before, 5).unwrap();
        assert!(!History::path(dir.path()).exists());

        let after = values(&[("standin.away", json!("auto")), ("peer.x", json!({"a": 1}))]);
        try_record(dir.path(), &Origin::peer("laptop"), &before, &after, 1_000).unwrap();
        let history = History::load(&History::path(dir.path())).unwrap();
        assert_eq!(history.changes("standin.away"), []);
        assert_eq!(
            history.changes("standin.label"),
            [Change {
                id: 2,
                at_ms: 1_000,
                by: By::Peer {
                    name: "laptop".to_owned()
                },
                via: Via::Peer,
                before: json!("Old"),
                after: Value::Null,
                restores: None,
            }]
        );
        let added = &history.changes("peer.x")[0];
        assert_eq!(
            (added.id, &added.before),
            (1, &Value::Null),
            "ids go in the keys' order"
        );
        assert_eq!(added.after, json!({"a": 1}));
    }

    /// The API lists each setting's changes newest first, with who and where in words, and
    /// only the latest one can be restored.
    #[test]
    fn the_history_lists_changes_newest_first() {
        let mut history = History::default();
        history.add(
            "standin.label",
            &Origin::web_ui(),
            json!("A"),
            json!("B"),
            10,
        );
        history.add("standin.label", &Origin::cli(), json!("B"), json!("C"), 20);
        let current = values(&[("standin.label", json!("C"))]);
        let listed = history.to_json(&current, Some("standin.label"));
        let setting = &listed["settings"][0];
        assert_eq!(setting["label"], "Stand-in: label");
        let changes = setting["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0]["at_ms"], 20);
        assert_eq!(changes[0]["by_shown"], "you");
        assert_eq!(changes[0]["via_shown"], "CLI");
        assert_eq!(changes[0]["restorable"], true);
        assert_eq!(changes[1]["via_shown"], "web UI");
        assert_eq!(changes[1]["restorable"], false);
        assert_eq!(
            changes[1]["why_not"],
            "it was changed again since, by you (CLI): restore that change first"
        );
        assert_eq!(
            history.to_json(&current, Some("peer.y"))["settings"],
            json!([])
        );
    }

    /// Each setting keeps its last 20 changes, with no time limit: the 21st drops the oldest,
    /// changes made in 1970 are kept, and other settings keep theirs.
    #[test]
    fn the_21st_change_drops_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let other = (values(&[]), values(&[("standin.model", json!("m"))]));
        try_record(dir.path(), &Origin::cli(), &other.0, &other.1, 0).unwrap();
        for n in 0..=KEEP {
            let before = values(&[("standin.label", json!(n))]);
            let after = values(&[("standin.label", json!(n + 1))]);
            try_record(dir.path(), &Origin::web_ui(), &before, &after, n as u64).unwrap();
        }
        let history = History::load(&History::path(dir.path())).unwrap();
        let changes = history.changes("standin.label");
        assert_eq!(changes.len(), KEEP);
        assert_eq!(changes[0].before, json!(1));
        assert_eq!(changes[0].at_ms, 1, "a change decades old is kept");
        assert_eq!(changes[KEEP - 1].after, json!(KEEP + 1));
        let last = changes[KEEP - 1].id;
        let now = json!(KEEP + 1);
        assert!(history.restorable("standin.label", last, &now).is_ok());
        assert_eq!(history.changes("standin.model").len(), 1);
        let dropped = changes[0].id - 1;
        assert_eq!(
            history
                .restorable("standin.label", dropped, &json!(1))
                .unwrap_err()
                .to_string(),
            format!(
                "the history of standin.label has no change {dropped}: it keeps the last 20 \
                 changes of each setting"
            )
        );
    }

    /// A change can be restored only while its setting holds the value it set: not once the
    /// setting holds another value, even if the history didn't see that change.
    #[test]
    fn a_change_is_restorable_only_while_its_value_holds() {
        let mut history = History::default();
        let id = history.add(
            "standin.label",
            &Origin::web_ui(),
            json!("A"),
            json!("B"),
            1,
        );
        assert_eq!(
            history
                .restorable("standin.label", id, &json!("B"))
                .unwrap()
                .before,
            json!("A")
        );
        assert_eq!(
            history.restorable("standin.label", id, &json!("Z")),
            Err(NotRestorable::ChangedSince { later: None })
        );
    }
}
