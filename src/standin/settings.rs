//! When the owner counts as away, who the stand-in answers, who it points askers to for
//! urgent matters, its limits, and the bar a place's practice must meet to go live.

use super::*;

/// When the owner counts as away, and so when the stand-in may answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Away {
    /// Follow your Outlook automatic replies: you are away while they are on.
    #[default]
    Auto,
    /// You are away.
    On,
    /// You are not away.
    Off,
}

impl Away {
    /// Whether the setting alone says the owner is away: only `on` does. With `auto`, the
    /// Outlook automatic replies decide (see [`away::Absence`]).
    pub fn is_away(self) -> bool {
        self == Self::On
    }

    /// The setting in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Auto => "auto: it follows your Outlook automatic replies",
            Self::On => "on: you are away",
            Self::Off => "off: you are not away",
        }
    }
}

/// Who the stand-in answers. Someone on `deny` is never answered; anyone else is answered
/// when `everyone` is true or they are on `allow`. People are email addresses or Teams user
/// IDs, kept as given; an asker is one of them when their ID or address is, in any case (see
/// [`Asker::is`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audience {
    /// Whether it answers everyone (but those on `deny`).
    #[serde(default = "default_everyone")]
    pub everyone: bool,
    /// People it answers when it doesn't answer everyone.
    #[serde(default)]
    pub allow: Vec<String>,
    /// People it never answers.
    #[serde(default)]
    pub deny: Vec<String>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

fn default_everyone() -> bool {
    true
}

impl Default for Audience {
    fn default() -> Self {
        Self {
            everyone: true,
            allow: Vec::new(),
            deny: Vec::new(),
            other: Map::new(),
        }
    }
}

impl Audience {
    /// Answers everyone.
    pub fn set_everyone(&mut self) {
        self.everyone = true;
        self.allow.clear();
        self.deny.clear();
    }

    /// Answers only `people` (email addresses or Teams user IDs).
    pub fn set_allow(&mut self, people: &[String]) -> Result<()> {
        self.allow = people_list(people)?;
        self.everyone = false;
        self.deny.clear();
        Ok(())
    }

    /// Answers everyone but `people` (email addresses or Teams user IDs).
    pub fn set_deny(&mut self, people: &[String]) -> Result<()> {
        self.deny = people_list(people)?;
        self.everyone = true;
        self.allow.clear();
        Ok(())
    }

    /// Who it answers, in words: "everyone", "everyone but a@contoso.com" or "only
    /// a@contoso.com, b@contoso.com".
    pub fn describe(&self) -> String {
        let allow = self.allow.join(", ");
        let deny = self.deny.join(", ");
        match (self.everyone, allow.is_empty(), deny.is_empty()) {
            (true, _, true) => "everyone".to_owned(),
            (true, _, false) => format!("everyone but {deny}"),
            (false, true, _) => "no one".to_owned(),
            (false, false, true) => format!("only {allow}"),
            (false, false, false) => format!("only {allow}, but never {deny}"),
        }
    }
}

/// `people` as a list of people: each one checked (see [`person`]), empty ones left out, each
/// one once, in the order given.
fn people_list(people: &[String]) -> Result<Vec<String>> {
    let mut list = Vec::new();
    for text in people.iter().filter(|text| !text.trim().is_empty()) {
        let entry = person(text)?;
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
    ensure!(
        !list.is_empty(),
        "give at least one person: an email address or a Teams user ID"
    );
    Ok(list)
}

/// `text` as a person: an email address, or a Teams user ID (a user's object ID, or an ID
/// with a prefix, like 29:...), trimmed and otherwise kept as given.
pub(super) fn person(text: &str) -> Result<String> {
    let text = text.trim();
    let one_word = !text.is_empty() && !text.chars().any(|c| c.is_whitespace() || c.is_control());
    let id = text.contains('@') || text.contains(':') || is_object_id(text);
    ensure!(
        one_word && id,
        "{text:?} isn't an email address or a Teams user ID (a user's object ID)"
    );
    Ok(text.to_owned())
}

/// Whether `text` is an object ID: a GUID, like 8f3c1b2a-4d5e-6f70-8192-a3b4c5d6e7f8.
fn is_object_id(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Who the stand-in points askers to for urgent matters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    /// Their name, as askers see it.
    pub name: String,
    /// Their Teams user: an email address or a Teams user ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams_user: Option<String>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Escalation {
    /// The contact in words: "Megan Bowen", or "Megan Bowen (Teams user megan@contoso.com)".
    pub fn describe(&self) -> String {
        match &self.teams_user {
            Some(user) => format!("{} (Teams user {user})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The stand-in's limits, which can't be turned off. A limit that is not set has its default;
/// one out of range (in a file changed by hand) counts as the nearest it may be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Most replies to one asker a day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replies_per_asker_per_day: Option<u32>,
    /// Least time between two replies in one chat, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_cooldown_secs: Option<u64>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Limits {
    /// Most replies to one asker a day: 1 to [`MAX_REPLIES_PER_ASKER_PER_DAY`].
    pub fn per_asker_per_day(&self) -> u32 {
        self.replies_per_asker_per_day
            .unwrap_or(DEFAULT_REPLIES_PER_ASKER_PER_DAY)
            .clamp(1, MAX_REPLIES_PER_ASKER_PER_DAY)
    }

    /// Least time between two replies in one chat, in seconds: a minute to a day.
    pub fn cooldown_secs(&self) -> u64 {
        self.chat_cooldown_secs
            .unwrap_or(DEFAULT_CHAT_COOLDOWN_SECS)
            .clamp(MIN_CHAT_COOLDOWN_SECS, MAX_CHAT_COOLDOWN_SECS)
    }

    pub(super) fn is_unset(&self) -> bool {
        self.replies_per_asker_per_day.is_none()
            && self.chat_cooldown_secs.is_none()
            && self.other.is_empty()
    }

    /// Sets the limits given and keeps the others. Neither can be turned off: replies per
    /// asker per day are 1 to [`MAX_REPLIES_PER_ASKER_PER_DAY`], and the chat cooldown is a
    /// minute to a day.
    pub fn set(
        &mut self,
        per_asker_per_day: Option<u32>,
        chat_cooldown_secs: Option<u64>,
    ) -> Result<()> {
        if let Some(n) = per_asker_per_day {
            ensure!(
                (1..=MAX_REPLIES_PER_ASKER_PER_DAY).contains(&n),
                "replies per asker per day are 1 to {MAX_REPLIES_PER_ASKER_PER_DAY}, not {n}: \
                 the limit can't be turned off (to stop the stand-in, turn it off)"
            );
        }
        if let Some(secs) = chat_cooldown_secs {
            ensure!(
                (MIN_CHAT_COOLDOWN_SECS..=MAX_CHAT_COOLDOWN_SECS).contains(&secs),
                "a chat cooldown is a minute to a day, not {secs} seconds: it can't be turned off"
            );
        }
        self.replies_per_asker_per_day = per_asker_per_day.or(self.replies_per_asker_per_day);
        self.chat_cooldown_secs = chat_cooldown_secs.or(self.chat_cooldown_secs);
        Ok(())
    }

    /// The limits in words: "5 replies a day per asker, and at least 10m between two replies
    /// in a chat".
    pub fn describe(&self) -> String {
        let n = self.per_asker_per_day();
        format!(
            "{n} {} a day per asker, and at least {} between two replies in a chat",
            if n == 1 { "reply" } else { "replies" },
            timeout_text(self.cooldown_secs())
        )
    }
}

/// The bar a place's practice must meet before the stand-in goes live there (see
/// [`super::going_live`]): the least number of its answers the owner graded, and the share of
/// them that passed (graded good or small edits). A live place whose eval cases, run again
/// after a topic changed, pass under the share goes back to practice. A setting that is not
/// set has its default; one out of range (in a file changed by hand) counts as the nearest it
/// may be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoLive {
    /// The least number of graded answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub least_graded: Option<u32>,
    /// The least share of them that passed, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_passed: Option<u8>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl GoLive {
    /// The least number of graded answers: 1 to [`MAX_LEAST_GRADED`], by default
    /// [`DEFAULT_LEAST_GRADED`].
    pub fn least_graded(&self) -> u32 {
        self.least_graded
            .unwrap_or(DEFAULT_LEAST_GRADED)
            .clamp(1, MAX_LEAST_GRADED)
    }

    /// The least share passed, in percent: 1 to 100, by default [`DEFAULT_SHARE_PASSED`].
    pub fn share_passed(&self) -> u8 {
        self.share_passed
            .unwrap_or(DEFAULT_SHARE_PASSED)
            .clamp(1, 100)
    }

    pub(super) fn is_unset(&self) -> bool {
        self.least_graded.is_none() && self.share_passed.is_none() && self.other.is_empty()
    }

    /// Sets the settings given and keeps the others: the least number graded 1 to
    /// [`MAX_LEAST_GRADED`], the share passed 1 to 100 percent. A refused change changes
    /// nothing.
    pub fn set(&mut self, least_graded: Option<u32>, share_passed: Option<u8>) -> Result<()> {
        if let Some(n) = least_graded {
            ensure!(
                (1..=MAX_LEAST_GRADED).contains(&n),
                "the least number of graded answers is 1 to {MAX_LEAST_GRADED}, not {n}"
            );
        }
        if let Some(share) = share_passed {
            ensure!(
                (1..=100).contains(&share),
                "the share passed is 1 to 100 percent, not {share}"
            );
        }
        self.least_graded = least_graded.or(self.least_graded);
        self.share_passed = share_passed.or(self.share_passed);
        Ok(())
    }

    /// The bar in words: "at least 10 graded answers, 80% of them passed (good or small
    /// edits)".
    pub fn describe(&self) -> String {
        let n = self.least_graded();
        format!(
            "at least {n} graded {}, {}% of them passed (good or small edits)",
            if n == 1 { "answer" } else { "answers" },
            self.share_passed()
        )
    }
}

/// The chat cooldown `text` gives, in seconds: a number and a unit (s, m, h or d), like 10m,
/// from a minute to a day.
pub fn parse_cooldown(text: &str) -> std::result::Result<u64, String> {
    parse_timeout(text.trim())
        .ok()
        .filter(|secs| (MIN_CHAT_COOLDOWN_SECS..=MAX_CHAT_COOLDOWN_SECS).contains(secs))
        .ok_or_else(|| {
            format!(
                "a chat cooldown is a number and a unit (s, m, h or d) from 1m to 1d, like \
                 10m, not {text:?}"
            )
        })
}

/// The retention `text` gives, in days, as `proofkin standin retention` takes it: a number and
/// a unit (s, m, h or d) that make whole days, like 30d, from 1d to [`MAX_RETENTION_DAYS`].
pub fn parse_retention(text: &str) -> std::result::Result<u32, String> {
    duration_secs(text)
        .filter(|secs| secs % DAY_SECS == 0)
        .and_then(|secs| u32::try_from(secs / DAY_SECS).ok())
        .filter(|days| (1..=MAX_RETENTION_DAYS).contains(days))
        .ok_or_else(|| {
            format!(
                "a retention is whole days from 1d to {MAX_RETENTION_DAYS}d, like 30d, not \
                 {text:?}"
            )
        })
}

/// The seconds `text` gives, trimmed: a number and a unit (s, m, h or d), like 2d; none when it
/// is something else, or no time at all.
pub(super) fn duration_secs(text: &str) -> Option<u64> {
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => DAY_SECS,
        _ => return None,
    };
    let number: u64 = number.parse().ok()?;
    number.checked_mul(unit).filter(|&secs| secs > 0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::people;
    use super::*;

    /// A chat cooldown is a number and a unit (s, m, h or d), from a minute to a day.
    #[test]
    fn the_chat_cooldown_is_a_number_and_a_unit_from_a_minute_to_a_day() {
        assert_eq!(parse_cooldown("10m"), Ok(600));
        assert_eq!(parse_cooldown(" 90s "), Ok(90));
        assert_eq!(parse_cooldown("2h"), Ok(7200));
        assert_eq!(parse_cooldown("1d"), Ok(86_400));
        for wrong in ["0m", "30s", "2d", "10", "ten minutes", ""] {
            let error = parse_cooldown(wrong).unwrap_err();
            assert!(error.contains("from 1m to 1d"), "{wrong}: {error}");
        }
    }

    /// Neither limit can be turned off: replies per asker per day are 1 to 50 and the chat
    /// cooldown a minute to a day. A limit left out is kept, a refused change changes
    /// nothing, and a limit out of range in a file changed by hand counts as the nearest it
    /// may be.
    #[test]
    fn the_limits_cannot_be_turned_off() {
        let mut limits = Limits::default();
        limits.set(Some(3), None).unwrap();
        limits.set(None, Some(1800)).unwrap();
        assert_eq!(limits.per_asker_per_day(), 3);
        assert_eq!(limits.cooldown_secs(), 1800);
        assert_eq!(
            limits.describe(),
            "3 replies a day per asker, and at least 30m between two replies in a chat"
        );
        let before = limits.clone();
        let wrong: [(Option<u32>, Option<u64>); 6] = [
            (Some(0), None),
            (Some(51), None),
            (None, Some(0)),
            (None, Some(30)),
            (None, Some(86_401)),
            (Some(4), Some(0)),
        ];
        for (per_day, cooldown) in wrong {
            assert!(
                limits.set(per_day, cooldown).is_err(),
                "{per_day:?} {cooldown:?}"
            );
        }
        assert_eq!(limits, before, "a refused change changed the limits");
        limits.set(Some(1), Some(60)).unwrap();
        assert_eq!(
            limits.describe(),
            "1 reply a day per asker, and at least 1m between two replies in a chat"
        );
        let edited: Limits = serde_json::from_value(json!({
            "replies_per_asker_per_day": 0,
            "chat_cooldown_secs": 0
        }))
        .unwrap();
        assert_eq!(edited.per_asker_per_day(), 1);
        assert_eq!(edited.cooldown_secs(), 60);
    }

    /// Audience entries are email addresses or Teams user IDs, kept as given (trimmed, each
    /// once). Allowing people answers only them, denying people answers everyone but them,
    /// and everyone answers everyone; a refused change changes nothing, and each keeps the
    /// audience's fields this version doesn't know.
    #[test]
    fn audience_entries_are_kept_as_given() {
        let mut audience = Audience::default();
        assert_eq!(audience.describe(), "everyone");
        let guid = "8f3c1b2a-4d5e-6f70-8192-a3b4c5d6e7f8";
        let allow = people(&[
            " Sam.Lee@Contoso.com ",
            "29:1a2b3c",
            "",
            "Sam.Lee@Contoso.com",
            guid,
        ]);
        audience.set_allow(&allow).unwrap();
        assert!(!audience.everyone);
        assert_eq!(audience.allow, ["Sam.Lee@Contoso.com", "29:1a2b3c", guid]);
        assert_eq!(
            audience.describe(),
            format!("only Sam.Lee@Contoso.com, 29:1a2b3c, {guid}")
        );
        audience
            .set_deny(&people(&["someone@fabrikam.com"]))
            .unwrap();
        assert!(audience.everyone);
        assert!(audience.allow.is_empty());
        assert_eq!(audience.describe(), "everyone but someone@fabrikam.com");
        let wrong: [&[&str]; 5] = [&["Sam Lee"], &["sam"], &["8f3c1b2a"], &[""], &[]];
        for people_given in wrong {
            assert!(
                audience.set_allow(&people(people_given)).is_err(),
                "{people_given:?}"
            );
        }
        assert!(audience.everyone);
        assert_eq!(audience.deny, ["someone@fabrikam.com"]);
        audience.other.insert("groups".into(), json!(["payments"]));
        audience.set_everyone();
        assert_eq!(audience.describe(), "everyone");
        assert_eq!(audience.other["groups"], json!(["payments"]));
    }

    /// The escalation contact is a name and maybe a Teams user (an email address or a Teams
    /// user ID). Setting it again replaces both and keeps the contact's fields this version
    /// doesn't know; one without a name, or with a Teams user that isn't one, is refused.
    #[test]
    fn the_escalation_contact_has_a_name_and_maybe_a_teams_user() {
        let mut standin = StandIn::default();
        standin
            .set_escalation(" Megan Bowen ", Some("megan@contoso.com"))
            .unwrap();
        let contact = standin.escalation.clone().unwrap();
        assert_eq!(contact.name, "Megan Bowen");
        assert_eq!(contact.teams_user.as_deref(), Some("megan@contoso.com"));
        assert_eq!(
            contact.describe(),
            "Megan Bowen (Teams user megan@contoso.com)"
        );
        let other = &mut standin.escalation.as_mut().unwrap().other;
        other.insert("note".into(), json!("on call in March"));
        standin.set_escalation("Sam Lee", None).unwrap();
        let contact = standin.escalation.clone().unwrap();
        assert_eq!(contact.describe(), "Sam Lee");
        assert_eq!(contact.other["note"], json!("on call in March"));
        assert!(standin.set_escalation("  ", None).is_err());
        let refused = standin.set_escalation("Megan Bowen", Some("Megan Bowen"));
        assert!(refused.is_err());
        assert_eq!(standin.escalation, Some(contact));
    }
}
