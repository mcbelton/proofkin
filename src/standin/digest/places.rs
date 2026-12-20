//! The digest's section for each place (see docs/stand-in.md, "Back, and the digest"): how
//! the stand-in did in each chat, team and channel the owner lists, and anywhere else, over
//! the digest's period, counted from its log alone.
//!
//! A question belongs to the place the owner lists now where it was asked, by its IDs in the
//! log (see [`StandIn::place_in_chat`] and [`StandIn::place_in_channel`]): a watched
//! channel's question to its channel, or else its team; a chat's question to its chat. One
//! asked anywhere else (a 1:1 chat, a chat not listed, a peer's) belongs to the section for
//! everywhere else, which the digest has only when such a question was asked. Every place
//! the owner lists has its section, with its status now (practice, live or paused), even
//! without a question.

use serde_json::{Value, json};

use super::super::StandIn;
use super::super::chats::ChatKind;
use super::super::listening::{Listed, OffSubject, PlaceStatus};
use super::super::log::Entry;
use super::{Decision, plural};
use crate::workiq::notice;

/// What the section for everywhere the owner doesn't list is called.
pub const ELSEWHERE: &str = "everywhere else: 1:1 chats, chats you don't list and peers";

/// How many questions the stand-in decided each way in one place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaceCounts {
    /// Every question asked there in the period.
    pub asked: usize,
    /// Those it answered (where it practices: would have answered).
    pub answered: usize,
    /// Those it took a message for.
    pub taken: usize,
    /// Those off the place's subject that it stayed quiet about (see [`OffSubject`]).
    pub quiet: usize,
    /// Those it skipped otherwise.
    pub skipped: usize,
    /// Those it asked a clarifying question about.
    pub clarified: usize,
}

impl PlaceCounts {
    /// Counts `entry` as one more question asked there.
    fn count(&mut self, entry: &Entry) {
        let counted = match entry.decision {
            Decision::Answer => &mut self.answered,
            Decision::TakeMessage => &mut self.taken,
            Decision::Skip if entry.off_subject == Some(OffSubject::StayQuiet) => &mut self.quiet,
            Decision::Skip => &mut self.skipped,
            Decision::Clarify => &mut self.clarified,
            Decision::AnswerCandidate => return,
        };
        *counted += 1;
        self.asked += 1;
    }

    /// The share of the questions asked there that it answered, in percent, rounded; none
    /// without a question.
    pub fn share(&self) -> Option<u8> {
        if self.asked == 0 {
            return None;
        }
        let percent = (self.answered * 200 + self.asked) / (self.asked * 2);
        Some(u8::try_from(percent).unwrap_or(100))
    }

    /// "4 questions: 2 answered (50%), 1 message taken, 1 stayed quiet, 0 skipped", then ", 1
    /// clarifying question asked" when it asked any, or "no questions".
    pub fn describe(&self) -> String {
        let Some(share) = self.share() else {
            return "no questions".to_owned();
        };
        let clarified = match self.clarified {
            0 => String::new(),
            n => format!(
                ", {} asked",
                plural(n, "clarifying question", "clarifying questions")
            ),
        };
        format!(
            "{}: {} answered ({share}%), {}, {} stayed quiet, {} skipped{clarified}",
            plural(self.asked, "question", "questions"),
            self.answered,
            plural(self.taken, "message taken", "messages taken"),
            self.quiet,
            self.skipped
        )
    }

    fn to_json(self) -> Value {
        json!({
            "asked": self.asked,
            "answered": self.answered,
            "taken": self.taken,
            "quiet": self.quiet,
            "skipped": self.skipped,
            "clarified": self.clarified,
        })
    }
}

/// How the stand-in did in one place over a digest's period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceDigest {
    /// The place the owner lists, by its IDs; none for everywhere else.
    pub listed: Option<Listed>,
    /// The place in words, like `the group chat "Design review"`, cleaned to one line; or
    /// [`ELSEWHERE`].
    pub name: String,
    /// Whether the stand-in practices, is live or is paused there now; none for everywhere
    /// else.
    pub status: Option<PlaceStatus>,
    pub counts: PlaceCounts,
}

impl PlaceDigest {
    /// The section as the digest prints it: the place, its status and its counts.
    pub fn describe(&self) -> String {
        let status = match self.status {
            Some(status) => format!(" ({})", status_name(status)),
            None => String::new(),
        };
        format!("  {}{status}: {}\n", self.name, self.counts.describe())
    }

    /// As the web UI's API gives it: the place by its IDs (null for everywhere else), its
    /// name, its status, its counts and the share answered, in percent (null without a
    /// question).
    pub fn to_json(&self) -> Value {
        json!({
            "listed": self.listed,
            "name": self.name,
            "status": self.status,
            "counts": self.counts.to_json(),
            "share": self.counts.share(),
        })
    }
}

/// The status in a word: practice, live or paused.
fn status_name(status: PlaceStatus) -> &'static str {
    match status {
        PlaceStatus::Practice => "practice",
        PlaceStatus::Live => "live",
        PlaceStatus::Paused => "paused",
    }
}

/// The sections of the questions `entries`, all asked in the digest's period, for the places
/// `standin` lists now: one for each, in the order it lists them (chats, teams, then
/// channels), then one for everywhere else when a question was asked there.
pub fn of(standin: &StandIn, entries: &[&Entry]) -> Vec<PlaceDigest> {
    let mut listed: Vec<Listed> = Vec::new();
    listed.extend(standin.chats.iter().map(|c| Listed::Chat(c.id.clone())));
    listed.extend(standin.teams.iter().map(|t| Listed::Team(t.id.clone())));
    listed.extend(standin.channels.iter().filter_map(|c| {
        let (team, channel) = (c.team_id.clone()?, c.channel_id.clone()?);
        Some(Listed::Channel { team, channel })
    }));
    let mut places: Vec<PlaceDigest> = Vec::new();
    for place in listed {
        if places
            .iter()
            .any(|known| known.listed.as_ref() == Some(&place))
        {
            continue;
        }
        let Ok(found) = standin.listed_place(&place) else {
            continue;
        };
        places.push(PlaceDigest {
            listed: Some(place),
            name: notice::clean(found.name.as_deref().unwrap_or_default()),
            status: Some(found.status),
            counts: PlaceCounts::default(),
        });
    }
    let mut elsewhere = PlaceDigest {
        listed: None,
        name: ELSEWHERE.to_owned(),
        status: None,
        counts: PlaceCounts::default(),
    };
    for entry in entries {
        let asked_in = listed_of(standin, entry);
        let section = asked_in
            .and_then(|asked_in| {
                places
                    .iter_mut()
                    .find(|place| place.listed.as_ref() == Some(&asked_in))
            })
            .unwrap_or(&mut elsewhere);
        section.counts.count(entry);
    }
    if elsewhere.counts.asked > 0 {
        places.push(elsewhere);
    }
    places
}

/// The place `standin` lists now where the question of `entry` was asked: its channel's (or
/// else its team's) for a watched channel's question, its chat's for a chat's; none anywhere
/// it doesn't list.
fn listed_of(standin: &StandIn, entry: &Entry) -> Option<Listed> {
    let place = match &entry.team_id {
        Some(team) => standin.place_in_channel(team, &entry.chat),
        None => standin.place_in_chat(&entry.chat, ChatKind::Group),
    };
    place.listed
}

#[cfg(test)]
pub(in crate::standin::digest) mod tests {
    use super::super::super::channels::{Channel, Thread};
    use super::super::super::listening::{ChatType, ListenedChat, ListenedTeam, Mode};
    use super::super::super::{Away, Judgment, Lacking, Question, Reply, parse_asker};
    use super::super::{Counts, Digest};
    use super::*;
    use crate::profile::Profile;
    use crate::standin::log;

    /// A group chat Alice lists, where the stand-in practices.
    pub(in crate::standin::digest) const DESIGN: &str = "19:design@thread.v2";
    /// A group chat Alice lists, where the stand-in is paused.
    const PAUSED: &str = "19:paused@thread.v2";
    /// A team Alice lists, where the stand-in is live, and two of its channels: one she
    /// lists on its own, in practice, and one she doesn't.
    const TEAM: &str = "00000000-0000-0000-0000-000000000001";
    const LISTED_CHANNEL: &str = "19:listed@thread.tacv2";
    const OTHER_CHANNEL: &str = "19:other@thread.tacv2";
    /// A 1:1 chat, which she can't list.
    const ONE_ON_ONE: &str = "19:alice_adele@unq.gbl.spaces";

    /// "2026-12-14 10:00", in UTC, in seconds since the Unix epoch.
    pub(in crate::standin::digest) fn utc(time: &str) -> i64 {
        chrono::NaiveDateTime::parse_from_str(&format!("{time}:00"), "%Y-%m-%d %H:%M:%S")
            .unwrap()
            .and_utc()
            .timestamp()
    }

    /// Alice's profile in `dir`, with her stand-in on and her away.
    pub(in crate::standin::digest) fn alice(dir: &tempfile::TempDir) -> Profile {
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let standin = StandIn {
            enabled: true,
            away: Away::On,
            ..StandIn::default()
        };
        standin.save(&profile.standin_path()).unwrap();
        profile
    }

    /// How a logged question was decided.
    #[derive(Debug, Clone, Copy)]
    pub(in crate::standin::digest) enum Decided {
        Answered,
        Taken,
        /// A message taken because the stand-in lacked what this says.
        Lacked(Lacking),
        Quiet,
        Skipped,
        Clarified,
    }

    /// Logs `text`, asked by Adele Vance at `time` in the chat or channel `chat` (of the team
    /// `team`, for a channel), decided as `decided`, routed to `topic` if given.
    pub(in crate::standin::digest) fn logged(
        profile: &Profile,
        text: &str,
        time: &str,
        (chat, team): (&str, Option<&str>),
        decided: Decided,
        topic: Option<&str>,
    ) -> Entry {
        let at = utc(time);
        let question = Question {
            id: format!("message-{at}"),
            text: text.to_owned(),
            asker: parse_asker("Adele Vance <adele@contoso.com>").unwrap(),
            chat: chat.to_owned(),
            at: at as u64,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let (decision, off_subject, lacking) = match decided {
            Decided::Answered => (Decision::Answer, None, None),
            Decided::Taken => (Decision::TakeMessage, None, None),
            Decided::Lacked(what) => (Decision::TakeMessage, None, Some(what)),
            Decided::Quiet => (Decision::Skip, Some(OffSubject::StayQuiet), None),
            Decided::Skipped => (Decision::Skip, None, None),
            Decided::Clarified => (Decision::Clarify, None, None),
        };
        let judged = Judgment {
            decision,
            rule: 8,
            reason: "decided".to_owned(),
            reasons: vec!["decided".to_owned()],
            topic: topic.map(str::to_owned),
            answer: None,
            sources: Vec::new(),
            reply: (decision != Decision::Skip)
                .then(|| Reply("Alice Smith's stand-in (AI): noted.".to_owned(), None)),
            off_subject,
            ask_for_rest: None,
            model: None,
            model_use: Default::default(),
            away_line: None,
            lacking,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        };
        let thread = team.map(|team| Thread {
            team: team.to_owned(),
            root: format!("root-{at}"),
        });
        log::record(profile, &question, thread.as_ref(), &judged).unwrap()
    }

    /// Each place the owner lists has a section with its status now, even without a
    /// question; a channel's question counts in its channel when she lists it, else in its
    /// team; questions anywhere else count in a section of their own. Each section counts
    /// what the log says was decided there, staying quiet apart from other skips, with the
    /// share answered, and together the sections count every question the digest does.
    #[test]
    fn the_per_place_counts_match_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let mut standin = StandIn::load(&profile.standin_path()).unwrap();
        let chat = |id: &str, name: &str, status| ListenedChat {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ChatType::Group,
            mode: Mode::AnyQuestion,
            status: Some(status),
            ..ListenedChat::default()
        };
        standin.chats = vec![
            chat(DESIGN, "Design review", PlaceStatus::Practice),
            chat(PAUSED, "Old project", PlaceStatus::Paused),
        ];
        standin.teams = vec![ListenedTeam {
            id: TEAM.to_owned(),
            name: "Payments".to_owned(),
            mode: Mode::Mentioned,
            ..ListenedTeam::default()
        }];
        standin.channels = vec![Channel {
            team: "Payments".to_owned(),
            team_id: Some(TEAM.to_owned()),
            channel: "Releases".to_owned(),
            channel_id: Some(LISTED_CHANNEL.to_owned()),
            status: Some(PlaceStatus::Practice),
            ..Channel::default()
        }];
        standin.save(&profile.standin_path()).unwrap();

        let design = (DESIGN, None);
        let listed_channel = (LISTED_CHANNEL, Some(TEAM));
        let other_channel = (OTHER_CHANNEL, Some(TEAM));
        let asked = [
            (design, Decided::Answered),
            (design, Decided::Answered),
            (design, Decided::Lacked(Lacking::Knowledge)),
            (design, Decided::Quiet),
            (design, Decided::Skipped),
            (listed_channel, Decided::Answered),
            (listed_channel, Decided::Clarified),
            (other_channel, Decided::Taken),
            (other_channel, Decided::Answered),
            (other_channel, Decided::Answered),
            ((ONE_ON_ONE, None), Decided::Answered),
            (("bob-peer", None), Decided::Skipped),
        ];
        for (n, (place, decided)) in asked.into_iter().enumerate() {
            let time = format!("2026-12-14 1{}:{:02}", n / 6, n % 6 * 5);
            logged(&profile, "Any news?", &time, place, decided, None);
        }
        // Before the period: in no section.
        let before = "2026-12-13 10:00";
        logged(&profile, "Old?", before, design, Decided::Answered, None);

        let (from, to) = (utc("2026-12-14 08:00"), utc("2026-12-14 18:00"));
        let tz = chrono::Utc;
        let digest = Digest::build(&profile, from, to, from, to, &tz).unwrap();
        let counts = |asked, answered, taken, quiet, skipped, clarified| PlaceCounts {
            asked,
            answered,
            taken,
            quiet,
            skipped,
            clarified,
        };
        let sections: Vec<(&str, Option<PlaceStatus>, PlaceCounts)> = digest
            .places
            .iter()
            .map(|place| (place.name.as_str(), place.status, place.counts))
            .collect();
        assert_eq!(
            sections,
            [
                (
                    "the group chat \"Design review\"",
                    Some(PlaceStatus::Practice),
                    counts(5, 2, 1, 1, 1, 0),
                ),
                (
                    "the group chat \"Old project\"",
                    Some(PlaceStatus::Paused),
                    counts(0, 0, 0, 0, 0, 0),
                ),
                (
                    "the team \"Payments\"",
                    Some(PlaceStatus::Live),
                    counts(3, 2, 1, 0, 0, 0),
                ),
                (
                    "the channel \"Payments / Releases\"",
                    Some(PlaceStatus::Practice),
                    counts(2, 1, 0, 0, 0, 1),
                ),
                (ELSEWHERE, None, counts(2, 1, 0, 0, 1, 0)),
            ]
        );

        // Recounted straight from the log, place by place.
        let log = log::all(&profile).unwrap();
        let in_period: Vec<&Entry> = log
            .iter()
            .filter(|entry| (from..=to).contains(&(entry.at as i64)))
            .collect();
        let of_chats = |chats: &[&str]| {
            let mut counted = PlaceCounts::default();
            for entry in in_period
                .iter()
                .filter(|e| chats.contains(&e.chat.as_str()))
            {
                counted.count(entry);
            }
            counted
        };
        assert_eq!(digest.places[0].counts, of_chats(&[DESIGN]));
        assert_eq!(digest.places[2].counts, of_chats(&[OTHER_CHANNEL]));
        assert_eq!(digest.places[3].counts, of_chats(&[LISTED_CHANNEL]));
        assert_eq!(digest.places[4].counts, of_chats(&[ONE_ON_ONE, "bob-peer"]));
        let total: usize = digest.places.iter().map(|place| place.counts.asked).sum();
        assert_eq!(total, digest.counts.total());
        assert_eq!(total, in_period.len());
        let quiet: usize = digest.places.iter().map(|place| place.counts.quiet).sum();
        let skipped: usize = digest.places.iter().map(|place| place.counts.skipped).sum();
        assert_eq!(
            digest.counts,
            Counts {
                answered: 6,
                taken: 2,
                skipped: quiet + skipped,
                clarified: 1,
            }
        );
        assert_eq!(digest.places[0].counts.share(), Some(40));
        assert_eq!(digest.places[1].counts.share(), None);
        assert_eq!(digest.places[2].counts.share(), Some(67));

        let text = digest.describe("Alice Smith", "alice", &tz);
        for part in [
            "\nplaces:\n",
            "  the group chat \"Design review\" (practice): 5 questions: 2 answered (40%), 1 \
             message taken, 1 stayed quiet, 1 skipped\n",
            "  the group chat \"Old project\" (paused): no questions\n",
            "  the channel \"Payments / Releases\" (practice): 2 questions: 1 answered (50%), 0 \
             messages taken, 0 stayed quiet, 0 skipped, 1 clarifying question asked\n",
        ] {
            assert!(text.contains(part), "{part:?} is not in:\n{text}");
        }
        let json = digest.to_json();
        let design = &json["places"][0];
        assert_eq!(design["listed"], json!({ "chat": DESIGN }));
        assert_eq!(design["status"], "practice");
        assert_eq!(design["share"], 40);
        assert_eq!(
            design["counts"],
            json!({
                "asked": 5, "answered": 2, "taken": 1, "quiet": 1, "skipped": 1, "clarified": 0,
            })
        );
        assert_eq!(json["places"][4]["listed"], Value::Null);
        assert_eq!(json["places"][4]["status"], Value::Null);
    }
}
