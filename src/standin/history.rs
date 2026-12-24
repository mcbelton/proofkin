//! The stand-in's settings as the settings history records them (#2622, see
//! [`crate::settings_history`]): its own settings, each under `standin.FIELD`, and the
//! owner's brief for each place it listens in, under `standin.brief.chat.ID`,
//! `standin.brief.team.ID` and `standin.brief.channel.TEAM/CHANNEL`. Its topics, the places'
//! other settings and what it keeps on its own (such as the places sent back to practice)
//! aren't recorded.

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::{DraftSources, StandIn};
use crate::profile::Profile;
use crate::settings_history::{History, NotRestorable, Origin, Values};

/// The stand-in's settings the history records, as its file names them.
pub const FIELDS: [&str; 20] = [
    "enabled",
    "away",
    "label",
    "away_message",
    "never",
    "audience",
    "escalation",
    "limits",
    "labels",
    "model",
    "agent",
    "retention_days",
    "status_message",
    "teams_replies",
    "unlisted_chats",
    "mention_names",
    "digest_daily",
    "confidence_label",
    "go_live",
    "draft_sources",
];

const BRIEF: &str = "standin.brief.";

/// `standin`'s settings as the history records them: each of [`FIELDS`] as its file has it
/// (null when left out, at its default), and each place's brief that isn't empty.
pub fn values(standin: &StandIn) -> Values {
    let mut values = Values::new();
    if let Ok(Value::Object(saved)) = serde_json::to_value(standin) {
        for field in FIELDS {
            let value = saved.get(field).cloned().unwrap_or(Value::Null);
            values.insert(format!("standin.{field}"), value);
        }
    }
    let briefs = standin
        .chats
        .iter()
        .map(|chat| (format!("chat.{}", chat.id), &chat.brief))
        .chain(
            standin
                .teams
                .iter()
                .map(|team| (format!("team.{}", team.id), &team.brief)),
        )
        .chain(
            standin
                .channels
                .iter()
                .map(|channel| (channel_key(channel), &channel.brief)),
        );
    for (place, brief) in briefs {
        if !brief.is_empty() {
            values.insert(format!("{BRIEF}{place}"), Value::String(brief.clone()));
        }
    }
    values
}

fn channel_key(channel: &super::channels::Channel) -> String {
    let team = channel.team_id.as_deref().unwrap_or(&channel.team);
    let name = channel.channel_id.as_deref().unwrap_or(&channel.channel);
    format!("channel.{team}/{name}")
}

/// Restores the change `id` of the stand-in's setting `setting` in `profile`, by `origin`:
/// sets the value it had before back, as the command that sets it would, recording the
/// restore as a change of its own. Refused, changing nothing, with [`NotRestorable`], when the
/// setting no longer holds the value that change set, or the value can't be set back (a place
/// no longer listed, an agent release that can't be used).
pub fn restore(profile: &Profile, setting: &str, id: u64, origin: Origin) -> Result<StandIn> {
    let path = profile.standin_path();
    let history_path = History::path(&profile.dir);
    StandIn::update_from(&path, &origin.restoring(id), |standin| {
        let history = History::load(&history_path)?;
        let current = values(standin).remove(setting).unwrap_or(Value::Null);
        let before = history.restorable(setting, id, &current)?.before.clone();
        set(profile, standin, setting, before)
    })
}

/// Sets `standin`'s setting `setting` to `value` (null: not set).
fn set(profile: &Profile, standin: &mut StandIn, setting: &str, value: Value) -> Result<()> {
    if let Some(place) = setting.strip_prefix(BRIEF) {
        let brief = value.as_str().unwrap_or_default().to_owned();
        let target = place_brief(standin, place)
            .ok_or_else(|| NotRestorable::Refused(NOT_LISTED.to_owned()))?;
        *target = brief;
        return Ok(());
    }
    let Some(field) = setting
        .strip_prefix("standin.")
        .filter(|field| FIELDS.contains(field))
    else {
        bail!("the stand-in has no setting {setting:?}");
    };
    match field {
        // These check what they set, as `proofkin standin agent`, `teams replies` and the web
        // UI's drafts' sources do.
        "draft_sources" => {
            let earlier = match value {
                Value::Null => DraftSources::default(),
                value => serde_json::from_value(value)
                    .map_err(|e| anyhow!("the earlier value of {field} can't be set back: {e}"))?,
            };
            standin.draft_sources.set(profile, earlier)?;
        }
        "agent" => {
            standin.set_agent(profile, value.as_str().unwrap_or_default())?;
        }
        "teams_replies" => standin.set_teams_replies(profile, value.as_bool() == Some(true))?,
        _ => {
            let Value::Object(mut saved) = serde_json::to_value(&*standin)? else {
                bail!("the stand-in's configuration isn't a JSON object");
            };
            match value {
                Value::Null => saved.remove(field),
                value => saved.insert(field.to_owned(), value),
            };
            *standin = serde_json::from_value(Value::Object(saved))
                .map_err(|e| anyhow!("the earlier value of {field} can't be set back: {e}"))?;
        }
    }
    Ok(())
}

const NOT_LISTED: &str = "the stand-in no longer listens in that place: list it again first";

/// Why a restore of the stand-in's setting `setting` would be refused now, though its change
/// still holds: the place of a brief is no longer listed.
pub fn restore_refused(standin: &StandIn, setting: &str) -> Option<String> {
    let place = setting.strip_prefix(BRIEF)?;
    (!lists_place(standin, place)).then(|| NOT_LISTED.to_owned())
}

/// Whether the stand-in still lists the place `place` (as [`values`] names it).
fn lists_place(standin: &StandIn, place: &str) -> bool {
    let Some((kind, id)) = place.split_once('.') else {
        return false;
    };
    match kind {
        "chat" => standin.chats.iter().any(|chat| chat.id == id),
        "team" => standin.teams.iter().any(|team| team.id == id),
        "channel" => standin
            .channels
            .iter()
            .any(|channel| channel_key(channel) == place),
        _ => false,
    }
}

/// The brief of the place `place` (as [`values`] names it), if the stand-in still lists it.
fn place_brief<'a>(standin: &'a mut StandIn, place: &str) -> Option<&'a mut String> {
    let (kind, id) = place.split_once('.')?;
    match kind {
        "chat" => standin
            .chats
            .iter_mut()
            .find(|chat| chat.id == id)
            .map(|chat| &mut chat.brief),
        "team" => standin
            .teams
            .iter_mut()
            .find(|team| team.id == id)
            .map(|team| &mut team.brief),
        "channel" => standin
            .channels
            .iter_mut()
            .find(|channel| channel_key(channel) == place)
            .map(|channel| &mut channel.brief),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_history::{By, Via};
    use serde_json::json;

    fn profile() -> (tempfile::TempDir, Profile) {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        (home, profile)
    }

    fn history(profile: &Profile) -> History {
        History::load(&History::path(&profile.dir)).unwrap()
    }

    /// A stand-in change made from the web UI is recorded under its setting, with the value
    /// before and after; one made in the background, which changes no recorded setting, isn't.
    #[test]
    fn a_stand_in_change_is_recorded_from_where_it_was_made() {
        let (_home, profile) = profile();
        let path = profile.standin_path();
        StandIn::update_from(&path, &Origin::web_ui(), |s| s.set_label("Ada's helper")).unwrap();
        StandIn::update(&path, |s| {
            s.teams_replies_refused = Some(5);
            Ok(())
        })
        .unwrap();
        let history = history(&profile);
        assert_eq!(history.settings.len(), 1);
        let change = &history.changes("standin.label")[0];
        assert_eq!((&change.by, change.via), (&By::Owner, Via::WebUi));
        assert_eq!(change.before, Value::Null);
        assert_eq!(change.after, json!("Ada's helper"));
    }

    /// Restore sets the stand-in's earlier value back and is recorded as a change of its own;
    /// a restore of a change made before a later one is refused, naming who changed it since,
    /// and changes nothing.
    #[test]
    fn a_stand_in_setting_is_restored_unless_changed_since() {
        let (_home, profile) = profile();
        let path = profile.standin_path();
        StandIn::update_from(&path, &Origin::web_ui(), |s| s.set_label("First")).unwrap();
        StandIn::update_from(&path, &Origin::cli(), |s| s.set_label("Second")).unwrap();
        let ids: Vec<u64> = history(&profile)
            .changes("standin.label")
            .iter()
            .map(|c| c.id)
            .collect();

        let refused = restore(&profile, "standin.label", ids[0], Origin::web_ui()).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "it was changed again since, by you (CLI): restore that change first"
        );
        assert_eq!(
            StandIn::load(&path).unwrap().label.as_deref(),
            Some("Second")
        );

        let restored = restore(&profile, "standin.label", ids[1], Origin::web_ui()).unwrap();
        assert_eq!(restored.label.as_deref(), Some("First"));
        let changes = history(&profile).changes("standin.label").to_vec();
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[2].restores, Some(ids[1]));
        assert_eq!(changes[2].via, Via::WebUi);
        assert_eq!(
            (&changes[2].before, &changes[2].after),
            (&json!("Second"), &json!("First"))
        );
    }

    /// What drafts may use is recorded and restored as one setting. A restore that would turn on
    /// a skill the profile no longer has is refused, and changes nothing.
    #[test]
    fn what_drafts_may_use_is_restored_unless_a_skill_of_it_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let profile = crate::standin::tests::profile_with_topics(root.path());
        profile
            .skills()
            .add("team-notes", "Keep them short.")
            .unwrap();
        let path = profile.standin_path();
        let setting = "standin.draft_sources";
        let skills = |skills: &[String], memory: bool| {
            StandIn::update_from(&path, &Origin::web_ui(), |s| {
                s.draft_sources.memory = Some(memory);
                s.draft_sources.set_skills(&profile, skills)
            })
            .unwrap();
            history(&profile).changes(setting).last().unwrap().id
        };
        let picked = ["team-notes".to_owned()];
        skills(&picked, false);
        let off = skills(&[], true);

        let restored = restore(&profile, setting, off, Origin::web_ui()).unwrap();
        assert_eq!(restored.draft_sources.memory, Some(false));
        assert_eq!(restored.draft_sources.skills, picked);

        let off = skills(&[], true);
        assert!(profile.skills().remove("team-notes").unwrap());
        let refused = restore(&profile, setting, off, Origin::web_ui()).unwrap_err();
        assert!(refused.to_string().contains("team-notes"), "{refused}");
        let kept = StandIn::load(&path).unwrap().draft_sources;
        assert_eq!((kept.memory, kept.skills), (Some(true), Vec::new()));
    }

    /// A place's brief is recorded under the place, and a restore of it once the place is no
    /// longer listed is refused, saying to list it again.
    #[test]
    fn a_places_brief_is_recorded_and_not_restored_once_the_place_is_gone() {
        let (_home, profile) = profile();
        let path = profile.standin_path();
        let chat: super::super::listening::ListenedChat =
            serde_json::from_value(json!({"id": "19:a@thread.v2"})).unwrap();
        StandIn::update_from(&path, &Origin::web_ui(), |s| {
            s.chats.push(super::super::listening::ListenedChat {
                brief: "Answer in French".to_owned(),
                ..chat
            });
            Ok(())
        })
        .unwrap();
        let setting = "standin.brief.chat.19:a@thread.v2";
        let id = history(&profile).changes(setting)[0].id;
        StandIn::update_from(&path, &Origin::web_ui(), |s| {
            s.chats.clear();
            Ok(())
        })
        .unwrap();
        let change = history(&profile).changes(setting)[1].clone();
        assert_eq!(
            (change.before, change.after),
            (json!("Answer in French"), Value::Null)
        );
        let refused = restore(&profile, setting, change.id, Origin::web_ui()).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the stand-in no longer listens in that place: list it again first"
        );
        let standin = StandIn::load(&path).unwrap();
        assert_eq!(
            restore_refused(&standin, setting).as_deref(),
            Some(NOT_LISTED),
            "the history lists it as not restorable, saying why"
        );
        assert_eq!(restore_refused(&standin, "standin.label"), None);
        assert!(id < change.id);
    }
}
