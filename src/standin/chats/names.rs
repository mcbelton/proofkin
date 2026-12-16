//! Where a question was asked, as the owner reads it in the queue, the digest and the answer
//! dialog: a chat or a channel by a name, never by its raw ID (see [`Asked::chat_name`]). Each
//! name is a phrase that reads in a sentence, like "Posts your answer as you in your chat with
//! Adele Vance". A chat is named by the name the owner listed it by (which `standin.json`
//! keeps already), else a group or meeting chat by its Teams topic, else by its asker, whose
//! name the log keeps, and how many others are in it; a channel by the names `standin.json`
//! keeps for it or its team. The name is for the owner only, never for the model, and its
//! other members' names are never kept.

use super::*;

/// What the chat list says of a chat that names it: its topic, and the Teams user IDs of its
/// members, when the list gave all of them; of those, only how many there are is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Naming {
    topic: Option<String>,
    members: Option<Vec<String>>,
}

impl Naming {
    /// What the chat `chat` of the chat list says that names it.
    pub(super) fn of(chat: &Value) -> Self {
        let topic = str_of(chat, "topic")
            .map(channels::clean)
            .filter(|topic| !topic.is_empty());
        let members = audience::listed(chat).map(|members| {
            members
                .iter()
                .filter_map(|member| str_of(member, "userId"))
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        });
        Self { topic, members }
    }
}

/// The chat of `kind` that `naming` says, as the owner reads it, for the question `asked`
/// there, the owner's Teams user ID being `owner`, and the name the owner listed it by
/// `listed`, if they did:
/// - a 1:1 chat: "your chat with" the asker;
/// - a group or meeting chat the owner listed: the group (or meeting) chat "listed";
/// - else one with a topic: the group (or meeting) chat "topic";
/// - else, by the asker and how many others besides the owner are in it: "your group chat
///   with A", "... with A and 1 other" or "... with A and 3 others", or, when the list didn't
///   give its members, "... with A and others".
///
/// None when nothing names it.
pub(super) fn chat(
    kind: ChatKind,
    naming: &Naming,
    owner: &str,
    asked: &Asked,
    listed: Option<&str>,
) -> Option<String> {
    let sender = &asked.sender;
    by_sender(
        kind,
        naming,
        owner,
        (&sender.id, sender.name.as_deref()),
        listed,
    )
}

/// The chat `chat` of the chat list, as the Inbox names where a request was asked (#2564),
/// the message being from the Teams user `sender` (their ID and name), the owner's Teams user
/// ID being `owner`, and the name the owner listed it by `listed`: as [`chat`] names it.
pub(crate) fn inbox_chat(
    chat: &Value,
    owner: &str,
    sender: (&str, &str),
    listed: Option<&str>,
) -> Option<String> {
    let kind = ChatKind::of(str_of(chat, "chatType"));
    let naming = Naming::of(chat);
    by_sender(kind, &naming, owner, (sender.0, Some(sender.1)), listed)
}

/// The chat as [`chat`] names it, for a question from `sender`: their Teams user ID and name.
fn by_sender(
    kind: ChatKind,
    naming: &Naming,
    owner: &str,
    sender: (&str, Option<&str>),
    listed: Option<&str>,
) -> Option<String> {
    let what = match kind {
        ChatKind::Meeting => "meeting chat",
        _ => "group chat",
    };
    let asker = sender.1.map(channels::clean);
    let asker = asker.filter(|name| !name.is_empty());
    if kind == ChatKind::OneOnOne {
        return asker.map(|asker| format!("your chat with {asker}"));
    }
    let listed = listed.map(channels::clean).filter(|name| !name.is_empty());
    if let Some(name) = listed.or_else(|| naming.topic.clone()) {
        return Some(format!("the {what} \"{name}\""));
    }
    let asker = asker?;
    let Some(members) = &naming.members else {
        return Some(format!("your {what} with {asker} and others"));
    };
    let others = members
        .iter()
        .filter(|id| !id.eq_ignore_ascii_case(owner) && !id.eq_ignore_ascii_case(sender.0))
        .count();
    Some(match others {
        0 => format!("your {what} with {asker}"),
        1 => format!("your {what} with {asker} and 1 other"),
        n => format!("your {what} with {asker} and {n} others"),
    })
}

/// The watched channel `channel` of the team `team`, as the owner reads it: by the names
/// `standin` keeps for it ("the channel "General" in the team "Payments""), or, for a
/// channel of a listed team, by the team's ("a channel of the team "Payments""). None when
/// `standin` keeps no name for either.
pub(crate) fn channel(standin: &StandIn, team: &str, channel: &str) -> Option<String> {
    let watched = standin.channels.iter().find(|watched| {
        watched
            .channel_id
            .as_deref()
            .is_some_and(|id| channels::same_id(id, channel))
    });
    if let Some(name) = watched.and_then(|watched| in_team(&watched.team, &watched.channel)) {
        return Some(name);
    }
    let named = |name: &str| Some(channels::clean(name)).filter(|name| !name.is_empty());
    standin
        .teams
        .iter()
        .find(|listed| channels::same_id(&listed.id, team))
        .and_then(|listed| named(&listed.name))
        .map(|team| format!("a channel of the team \"{team}\""))
}

/// The channel named `channel` of the team named `team`, as the owner reads it: "the channel
/// "General" in the team "Payments"", or "the channel "General"" when its team has no name.
/// None when the channel has none.
pub(crate) fn in_team(team: &str, channel: &str) -> Option<String> {
    let named = |name: &str| Some(channels::clean(name)).filter(|name| !name.is_empty());
    let name = named(channel)?;
    Some(match named(team) {
        Some(team) => format!("the channel \"{name}\" in the team \"{team}\""),
        None => format!("the channel \"{name}\""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "owner-id";

    fn asked_by(id: &str, name: &str) -> Asked {
        Asked {
            chat: "19:chat@thread.v2".to_owned(),
            thread: None,
            kind: ChatKind::Group,
            id: "m1".to_owned(),
            at: 0,
            sender: Sender {
                id: id.to_owned(),
                name: Some(name.to_owned()),
                tenant: None,
                identity_type: None,
            },
            text: "Is the build green?".to_owned(),
            read: false,
            mentioned: true,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            awaited: false,
            chat_name: None,
            html: None,
        }
    }

    fn listed(topic: &str, members: &[&str]) -> Naming {
        let members: Vec<Value> = members
            .iter()
            .map(|id| json!({ "userId": id, "displayName": "PRIVATE-TEXT member" }))
            .collect();
        Naming::of(&json!({ "topic": topic, "members": members }))
    }

    #[test]
    fn a_listed_chat_is_named_as_the_owner_listed_it_else_by_its_topic() {
        let naming = listed(" Release\nplanning ", &[OWNER, "m"]);
        let asked = asked_by("m", "Megan");
        assert_eq!(
            chat(
                ChatKind::Group,
                &naming,
                OWNER,
                &asked,
                Some(" Payments\nrelease ")
            )
            .as_deref(),
            Some("the group chat \"Payments release\""),
        );
        assert_eq!(
            chat(ChatKind::Meeting, &naming, OWNER, &asked, Some("Standup")).as_deref(),
            Some("the meeting chat \"Standup\""),
        );
        let unlisted = chat(ChatKind::Group, &naming, OWNER, &asked, Some(" ")).unwrap();
        assert_eq!(unlisted, "the group chat \"Release planning\"");
        let meeting = chat(ChatKind::Meeting, &naming, OWNER, &asked, None).unwrap();
        assert_eq!(meeting, "the meeting chat \"Release planning\"");
        let nameless = Asked {
            sender: Sender {
                name: None,
                ..asked.sender.clone()
            },
            ..asked.clone()
        };
        let named = chat(ChatKind::Group, &naming, OWNER, &nameless, None);
        assert_eq!(
            named.as_deref(),
            Some("the group chat \"Release planning\"")
        );
        let blank = listed(" \n ", &[OWNER, "m"]);
        let unlisted = chat(ChatKind::Group, &blank, OWNER, &asked, None).unwrap();
        assert_eq!(unlisted, "your group chat with Megan");
        let one = chat(ChatKind::OneOnOne, &naming, OWNER, &asked, None).unwrap();
        assert_eq!(one, "your chat with Megan");
    }

    #[test]
    fn an_unlisted_chat_is_named_by_its_asker_and_how_many_others_are_in_it() {
        let asked = asked_by("dale", "Dale\nLee");
        let one = listed("", &["DALE", OWNER]);
        assert_eq!(
            chat(ChatKind::OneOnOne, &one, "OWNER-ID", &asked, None).as_deref(),
            Some("your chat with Dale Lee"),
        );
        assert_eq!(
            chat(ChatKind::Group, &one, "OWNER-ID", &asked, None).as_deref(),
            Some("your group chat with Dale Lee"),
        );
        let two = listed("", &[OWNER, "megan", "DALE"]);
        assert_eq!(
            chat(ChatKind::Group, &two, OWNER, &asked, None).as_deref(),
            Some("your group chat with Dale Lee and 1 other"),
        );
        let many = listed("", &["megan", OWNER, "adele", "dale"]);
        let named = chat(ChatKind::Meeting, &many, OWNER, &asked, None).unwrap();
        assert_eq!(named, "your meeting chat with Dale Lee and 2 others");
        assert!(!named.contains("PRIVATE"), "{named}");
        let unlisted = Naming::of(&json!({ "topic": null }));
        assert_eq!(
            chat(ChatKind::Group, &unlisted, OWNER, &asked, None).as_deref(),
            Some("your group chat with Dale Lee and others"),
        );
        let nameless = Asked {
            sender: Sender {
                name: None,
                ..asked.sender.clone()
            },
            ..asked
        };
        assert_eq!(chat(ChatKind::Group, &many, OWNER, &nameless, None), None);
    }

    #[test]
    fn a_watched_channel_is_named_by_its_team_and_channel() {
        let mut standin = StandIn::default();
        standin.channels.push(channels::Channel {
            team: "Payments".to_owned(),
            team_id: Some("team-1".to_owned()),
            channel: "General".to_owned(),
            channel_id: Some("19:general@thread.tacv2".to_owned()),
            ..channels::Channel::default()
        });
        standin.teams.push(crate::standin::listening::ListenedTeam {
            id: "team-2".to_owned(),
            name: "Design".to_owned(),
            ..Default::default()
        });
        assert_eq!(
            channel(&standin, "team-1", "19:GENERAL@thread.tacv2").as_deref(),
            Some("the channel \"General\" in the team \"Payments\""),
        );
        assert_eq!(
            channel(&standin, "team-2", "19:other@thread.tacv2").as_deref(),
            Some("a channel of the team \"Design\""),
        );
        assert_eq!(channel(&standin, "team-3", "19:x@thread.tacv2"), None);
    }
}
