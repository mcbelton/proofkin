//! A message to code owners by mail (#4783): whom it goes to, and its subject. Its text is the
//! channel's (see [`super::message`]), and it goes out through the same [`super::outbox`], with a
//! log and so an outcome of its own.
//!
//! Only someone who can approve gets it, at the address the owner confirmed for them (see
//! [`super::people`]), and at most [`MAX_PEOPLE`] for a pull request. Its author, its last
//! pusher and who approved its head already never do, whichever of their logins the owner
//! confirmed, nor a team's members, whom no one confirmed. Just before it is sent, the directory
//! must still have each address as the same member's ([`still_members`]), which it is asked again
//! about an hour after it said so ([`Checked`]). Who can approve and doesn't get it is kept with
//! why, by name: no address is ever in a log.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::message::{MAX_PEOPLE, Rendered, listing};
use super::outbox::RETRY_MS;
use super::people::{self, People, Person};
use crate::profile::{Profile, WorkIqAccount};
use crate::pulls::approval_need::{ApprovalNeeded, ApprovalPerson};
use crate::repo_account::RepoRef;
use crate::workiq::audit::Purpose;
use crate::workiq::notice::{clean, clean_to, without_addresses};
use crate::workiq::people::Members;

/// How long looking up all of a mail's addresses may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long the directory's word for an address counts: past the next try of a mail whose people
/// couldn't all be looked up, so that it goes on from there.
const CHECKED_MS: i64 = RETRY_MS + 10 * 60_000;
const MAX_SLUG_CHARS: usize = 120;

const AUTHOR: &str = "opened the pull request";
const PUSHER: &str = "pushed to it last";
const APPROVED: &str = "approved it already";
const UNKNOWN: &str = "you haven't confirmed who they are";
const NOT_ASKED: &str = "the mail it reminds of didn't go to them";
/// Why no one gets a mail whose pull request's last pusher the host doesn't name.
const NO_PUSHER: &str = "who pushed to it last isn't known, so it may be them";

/// Someone a mail goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub name: String,
    pub address: String,
    /// The directory's entry for `address`, as it was when the owner confirmed them.
    user_id: String,
    host: String,
    login: String,
}

/// Who or what a mail leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub name: String,
    pub why: String,
}

/// Whom a mail goes to, and who else can approve.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Whom {
    pub people: Vec<Recipient>,
    pub left_out: Vec<LeftOut>,
    /// The directory entries of its pull request's author, its last pusher and who approved its
    /// head already, whatever login each is confirmed by.
    never: Vec<String>,
    /// For a reminder, the directory entries of those the mail it reminds of went to.
    asked: Option<Vec<String>>,
}

impl Whom {
    /// Those who can approve `needed`, of `repo`, by what the owner confirmed in `profile`.
    pub(super) fn of(profile: &Profile, repo: &RepoRef, needed: &ApprovalNeeded) -> Self {
        let known = profile
            .reload()
            .and_then(|profile| Ok((People::load(&profile)?, people::organization(&profile))));
        match known {
            Ok((known, organization)) => Self::among(&known, organization.as_deref(), repo, needed),
            Err(error) => Self {
                left_out: vec![LeftOut {
                    name: "everyone".to_owned(),
                    why: clean(&format!("who they are can't be read: {error:#}")),
                }],
                ..Self::default()
            },
        }
    }

    fn among(
        known: &People,
        organization: Option<&str>,
        repo: &RepoRef,
        needed: &ApprovalNeeded,
    ) -> Self {
        let named = [(&needed.author, AUTHOR), (&needed.pusher, PUSHER)];
        let named = named.iter();
        let mut own: Vec<(&str, &str)> = named
            .filter_map(|(who, why)| Some((who.as_deref()?, *why)))
            .collect();
        // Its host and its step can each name another last pusher: neither gets a mail.
        own.extend((needed.other_pushers.iter()).map(|who| (who.as_str(), PUSHER)));
        own.extend(needed.own.iter().map(|who| (who.name.as_str(), PUSHER)));
        own.extend((needed.approved_by.iter()).map(|who| (who.as_str(), APPROVED)));
        let entry = |login: &str| known.find(&repo.host, login)?.user_id.clone();
        let mut whom = Self {
            never: own.iter().filter_map(|(login, _)| entry(login)).collect(),
            ..Self::default()
        };
        for asked in needed.people.iter().chain(&needed.own) {
            let person = known.find(&repo.host, &asked.name).filter(|_| !asked.team);
            let whose = own.iter().find(|(login, _)| {
                let same = person.and_then(|person| person.user_id.clone());
                login.eq_ignore_ascii_case(&asked.name) || same.is_some() && entry(login) == same
            });
            let found = match whose {
                Some((_, why)) => Err(*why),
                None => recipient(person, organization, asked).and_then(|person| {
                    let known = needed.pusher.is_some();
                    known.then_some(person).ok_or(NO_PUSHER)
                }),
            };
            match found {
                Ok(person) if whom.people.iter().any(|known| known.is(&person)) => {}
                Ok(person) if whom.people.len() < MAX_PEOPLE => whom.people.push(person),
                found => {
                    let name = person.map_or_else(|| asked.label(), |person| &person.name);
                    let why = found.err().unwrap_or("a mail goes to at most 5 for each");
                    whom.leave(clean(name), why);
                }
            }
        }
        whom
    }

    fn leave(&mut self, name: String, why: impl Into<String>) {
        let left = LeftOut {
            name,
            why: why.into(),
        };
        if !self.left_out.contains(&left) {
            self.left_out.push(left);
        }
    }

    /// The directory entries of those it goes to.
    pub(super) fn ids(&self) -> Vec<String> {
        let ids = self.people.iter().map(|person| person.user_id.clone());
        ids.collect()
    }

    /// Makes it a reminder's, of a mail that went to the directory entries `asked`: only they
    /// get it, as far as they still can approve.
    pub(super) fn remind_only(&mut self, asked: Vec<String>) {
        let people = std::mem::take(&mut self.people).into_iter();
        let (stay, new): (Vec<_>, Vec<_>) =
            people.partition(|person| asked.contains(&person.user_id));
        self.people = stay;
        for person in new {
            self.leave(person.name, NOT_ASKED);
        }
        self.asked = Some(asked);
    }

    /// Whether all of `others` can get one mail with this one's: no one gets one that also asks
    /// for a pull request of their own or one they approved, or reminds of one they weren't asked
    /// for.
    fn goes_with(&self, others: &[&Self]) -> bool {
        let clash = |one: &Self, other: &Self| {
            one.people.iter().any(|person| {
                let asked = other.asked.as_ref();
                other.never.contains(&person.user_id)
                    || asked.is_some_and(|asked| !asked.contains(&person.user_id))
            })
        };
        !others
            .iter()
            .any(|other| clash(self, other) || clash(other, self))
    }

    /// Which of the pull requests that each of `whoms` is for go in one mail, by their places.
    pub(super) fn together(whoms: &[&Self]) -> Vec<usize> {
        let mut chosen: Vec<usize> = Vec::new();
        for (at, whom) in whoms.iter().enumerate() {
            let others: Vec<&Self> = chosen.iter().map(|&at| whoms[at]).collect();
            if whom.goes_with(&others) {
                chosen.push(at);
            }
        }
        chosen
    }

    /// Everyone of `whoms`, each once. One who gets it isn't among those left out.
    pub(super) fn all<'a>(whoms: impl IntoIterator<Item = &'a Self>) -> Self {
        let mut all = Self::default();
        let mut left = Vec::new();
        for whom in whoms {
            for person in &whom.people {
                if !all.people.iter().any(|known| known.is(person)) {
                    all.people.push(person.clone());
                }
            }
            all.never.extend(whom.never.iter().cloned());
            left.extend(whom.left_out.iter().cloned());
        }
        for LeftOut { name, why } in left {
            if !all.people.iter().any(|person| person.name == name) {
                all.leave(name, why);
            }
        }
        all
    }

    pub fn names(&self) -> Vec<String> {
        self.people
            .iter()
            .map(|person| person.name.clone())
            .collect()
    }

    /// Where the mail goes, in words.
    pub fn describe(&self) -> String {
        format!("mail to {}", listing(&self.names(), usize::MAX))
    }

    /// Why no one gets it.
    pub(super) fn why_no_one(&self) -> String {
        match not_mailed(&self.left_out) {
            left if left.is_empty() => {
                "no one who can approve it gets mail: no one is named who can".to_owned()
            }
            left => format!("no one who can approve it gets mail. {left}"),
        }
    }

    /// Whether everyone in it is still confirmed in `profile` with the same address, for an
    /// account of the same organization; else the name of one who isn't.
    pub(super) fn still_confirmed(&self, profile: &Profile) -> Result<Option<String>> {
        let (known, organization) = (People::load(profile)?, people::organization(profile));
        let gone = self.people.iter().find(|person| {
            let now = known.find(&person.host, &person.login);
            !now.is_some_and(|now| {
                now.address.as_ref() == Some(&person.address)
                    && now.mention(organization.as_deref()) == Ok(person.user_id.as_str())
            })
        });
        Ok(gone.map(|person| person.name.clone()))
    }
}

impl Recipient {
    /// Whether both are one person, as when two logins were confirmed for them.
    fn is(&self, other: &Self) -> bool {
        self.user_id == other.user_id || self.address.eq_ignore_ascii_case(&other.address)
    }
}

/// `person`, whom the owner confirmed for `asked`, as a mail's recipient, or why they get none.
fn recipient(
    person: Option<&Person>,
    organization: Option<&str>,
    asked: &ApprovalPerson,
) -> Result<Recipient, &'static str> {
    if asked.team {
        return Err("a team: its members aren't mailed");
    }
    let person = person.ok_or(UNKNOWN)?;
    let user_id = person.mention(organization)?.to_owned();
    let address = person.address.clone();
    Ok(Recipient {
        name: person.name.clone(),
        address: address.ok_or("no address is confirmed for them")?,
        user_id,
        host: person.host.clone(),
        login: person.login.clone(),
    })
}

/// Who gets no mail and why, in a sentence; empty when no one is left out.
pub(super) fn not_mailed(left_out: &[LeftOut]) -> String {
    if left_out.is_empty() {
        return String::new();
    }
    let left: Vec<String> = (left_out.iter())
        .map(|left| format!("{} ({})", left.name, left.why))
        .collect();
    format!("Not mailed: {}.", left.join("; "))
}

/// The subject of the mail with message `rendered` of `repo`. It holds nothing anyone wrote, so
/// a title can't change it.
pub(super) fn subject(repo: &RepoRef, rendered: &Rendered) -> String {
    let first = rendered.pulls.first().map_or(0, |pull| pull.number);
    let more = match rendered.pulls.len() {
        0 | 1 => String::new(),
        pulls => format!(" (+{})", pulls - 1),
    };
    let slug = clean_to(&repo.slug, MAX_SLUG_CHARS);
    let what = match rendered.reminder {
        true => "Reminder: approval needed",
        false => "Approval needed",
    };
    format!("{what}: {slug} PR {first}{more}")
}

/// The addresses that the directory lately had as a member's, kept in memory only.
#[derive(Default)]
pub(super) struct Checked(Mutex<CheckedFor>);

#[derive(Default)]
struct CheckedFor {
    /// The Work IQ account whose organization's directory said so.
    account: Option<WorkIqAccount>,
    /// The directory's entry for each address, and when it said so.
    members: HashMap<String, (String, i64)>,
}

impl Checked {
    /// What `account`'s directory said that still counts at `now_ms`.
    fn lately(&self, account: &WorkIqAccount, now_ms: i64) -> HashMap<String, String> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.account.as_ref() != Some(account) {
            *kept = CheckedFor {
                account: Some(account.clone()),
                ..CheckedFor::default()
            };
        }
        // One from later than now was kept before the clock was set back.
        (kept.members).retain(|_, (_, at_ms)| (0..CHECKED_MS).contains(&(now_ms - *at_ms)));
        let members = kept.members.iter();
        members
            .map(|(address, (id, _))| (address.clone(), id.clone()))
            .collect()
    }

    fn keep(&self, account: &WorkIqAccount, address: &str, id: &str, now_ms: i64) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.account.as_ref() == Some(account) {
            let said = (id.to_owned(), now_ms);
            kept.members.insert(address.to_owned(), said);
        }
    }
}

/// Takes those out of `whoms` whose address isn't the same member's any more, by the directory
/// of the organization of `profile`'s Work IQ account now. Each is looked up once, all through
/// one connection, unless `checked` has them. An error says why that isn't known, and then no one
/// may be mailed.
pub(super) async fn still_members(
    profile: &Profile,
    checked: &Checked,
    now_ms: i64,
    whoms: Vec<&mut Whom>,
) -> Result<(), String> {
    let mut known: HashMap<String, Option<String>> = HashMap::new();
    let looking = async {
        let profile = profile.reload()?;
        let (_, account) = profile.workiq_account()?;
        let lately = checked.lately(&account, now_ms);
        let mut members = Members::new(&profile, Purpose::PeopleCheck);
        for person in whoms.iter().flat_map(|whom| &whom.people) {
            let address = &person.address;
            if known.contains_key(address) {
                continue;
            }
            let id = match lately.get(address) {
                Some(id) if *id == person.user_id => Some(id.clone()),
                _ => members.find(address).await?.map(|member| member.id),
            };
            if let Some(id) = id.as_ref().filter(|id| lately.get(address) != Some(*id)) {
                checked.keep(&account, address, id, now_ms);
            }
            known.insert(address.clone(), id);
        }
        anyhow::Ok(())
    };
    let looked = tokio::time::timeout(LOOKUP_TIMEOUT, looking)
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("looking them up took too long")));
    if let Err(error) = looked {
        // The error can name whom it was for.
        return Err(clean(&without_addresses(&format!(
            "whether everyone is still in your organization couldn't be checked: {error:#}"
        ))));
    }
    for whom in whoms {
        let (stay, gone) = std::mem::take(&mut whom.people)
            .into_iter()
            .partition(|person| {
                let found = known.get(&person.address).and_then(Option::as_ref);
                found.is_some_and(|id| *id == person.user_id)
            });
        whom.people = stay;
        let gone: Vec<Recipient> = gone;
        for person in gone {
            whom.leave(
                person.name,
                "their address isn't a member's of your organization any more",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
impl Whom {
    /// A mail to people with these names, each at an address of their own.
    pub(super) fn named(names: &[&str]) -> Self {
        let person = |name: &&str| Recipient {
            name: (*name).to_owned(),
            address: format!("{name}@contoso.example"),
            user_id: format!("id-{name}"),
            host: "github.com".to_owned(),
            login: (*name).to_owned(),
        };
        Self {
            people: names.iter().map(person).collect(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::message::{render, sample};
    use super::*;
    use crate::profile::WorkIqConnection;
    use crate::pulls::approval_need::{ApprovalFacts, ApprovalNeed, need};
    use crate::pulls::approvals::{Approvals, LatestReview, Policy, PullReviews};

    fn repo() -> RepoRef {
        RepoRef {
            host: "github.com".into(),
            slug: "acme/shop".into(),
        }
    }

    /// Someone confirmed for `login`, whose directory entry is `id`'s, in `organization`.
    fn known(login: &str, id: &str, organization: &str) -> Value {
        json!({
            "host": "github.com", "login": login, "name": format!("{login}'s name"),
            "address": format!("{id}@contoso.example"), "user_id": id,
            "organization": organization,
        })
    }

    fn people(people: &[Value]) -> People {
        serde_json::from_value(json!({ "people": people })).unwrap()
    }

    fn asked(name: &str) -> ApprovalPerson {
        ApprovalPerson {
            name: name.into(),
            ..ApprovalPerson::default()
        }
    }

    fn among(known: &People, needed: &ApprovalNeeded) -> Whom {
        Whom::among(known, Some("tenant"), &repo(), needed)
    }

    fn left(whom: &Whom) -> Vec<(&str, &str)> {
        (whom.left_out.iter())
            .map(|left| (left.name.as_str(), left.why.as_str()))
            .collect()
    }

    /// #4783: only someone the owner confirmed with an address in the account's own organization
    /// gets a mail. A team, a login no one confirmed, one without an address and one of another
    /// organization don't, and each is named with why, never by an address.
    #[test]
    fn only_confirmed_people_of_the_organization_get_a_mail_and_the_others_are_named() {
        let mut unaddressed = known("dan", "dan", "tenant");
        for key in ["address", "user_id", "organization"] {
            unaddressed.as_object_mut().unwrap().remove(key);
        }
        let mut elsewhere = known("erin", "erin", "tenant");
        elsewhere["host"] = json!("corp.ghe.com");
        let known = people(&[
            known("Alice", "ana", "tenant"),
            known("carol", "carol", "fabrikam"),
            unaddressed,
            elsewhere,
        ]);
        let team = ApprovalPerson {
            team: true,
            ..asked("acme/web")
        };
        let needed = ApprovalNeeded {
            pusher: Some("dev".into()),
            people: vec![
                asked("alice"),
                asked("bob"),
                asked("carol"),
                asked("dan"),
                asked("erin"),
                team,
            ],
            ..ApprovalNeeded::default()
        };
        let whom = among(&known, &needed);
        assert_eq!(whom.names(), ["Alice's name"]);
        assert_eq!(whom.people[0].address, "ana@contoso.example");
        let left = left(&whom);
        assert_eq!(left.len(), 5, "{left:?}");
        for ((name, why), (who, part)) in left.into_iter().zip([
            ("bob", UNKNOWN),
            ("carol's name", "another organization"),
            ("dan's name", "no address is confirmed"),
            ("erin", UNKNOWN),
            ("acme/web", "a team"),
        ]) {
            assert_eq!(name, who);
            assert!(why.contains(part), "{name}: {why}");
        }
        assert!(!not_mailed(&whom.left_out).contains('@'));
    }

    /// #4783: who opened a pull request or pushed to it last never gets its mail, though both
    /// are confirmed code owners, also when it names them by another login of theirs.
    #[test]
    fn the_author_and_the_last_pusher_never_get_a_mail_by_any_of_their_logins() {
        let known = people(&[
            known("alice", "ana", "tenant"),
            known("author", "ana", "tenant"),
            known("pusher", "ben", "tenant"),
            known("carol", "carol", "tenant"),
        ]);
        let needed = ApprovalNeeded {
            author: Some("Author".into()),
            pusher: Some("pusher".into()),
            people: vec![asked("alice"), asked("PUSHER"), asked("carol")],
            own: vec![asked("author")],
            ..ApprovalNeeded::default()
        };
        let whom = among(&known, &needed);
        assert_eq!(whom.names(), ["carol's name"]);
        let expected = [
            ("alice's name", AUTHOR),
            ("pusher's name", PUSHER),
            ("author's name", AUTHOR),
        ];
        assert_eq!(left(&whom), expected);

        // Alone, there is no one to mail, and that is said with why.
        let only_own = ApprovalNeeded {
            people: vec![asked("alice"), asked("pusher")],
            ..needed
        };
        let no_one = among(&known, &only_own);
        assert!(no_one.people.is_empty());
        assert!(no_one.why_no_one().contains(AUTHOR), "{no_one:?}");
    }

    /// #4783: the step pushed as one person and the host names another as the head's committer:
    /// neither gets the mail. While no one is known to have pushed last, no one does.
    #[test]
    fn whoever_may_have_pushed_last_gets_no_mail() {
        let known = people(&[
            known("alice", "ana", "tenant"),
            known("pusher", "ben", "tenant"),
            known("committer", "carol", "tenant"),
        ]);
        let needed = ApprovalNeeded {
            pusher: Some("committer".into()),
            people: vec![asked("alice")],
            own: vec![asked("committer"), asked("pusher")],
            ..ApprovalNeeded::default()
        };
        let whom = among(&known, &needed);
        assert_eq!(whom.names(), ["alice's name"]);
        let expected = [("committer's name", PUSHER), ("pusher's name", PUSHER)];
        assert_eq!(left(&whom), expected);
        let to_pusher = Whom {
            never: Vec::new(),
            people: whom
                .people
                .iter()
                .cloned()
                .map(|mut person| {
                    person.user_id = "ben".into();
                    person
                })
                .collect(),
            ..Whom::default()
        };
        assert_eq!(Whom::together(&[&whom, &to_pusher]), [0]);

        let unknown = among(
            &known,
            &ApprovalNeeded {
                pusher: None,
                own: Vec::new(),
                ..needed
            },
        );
        assert!(unknown.people.is_empty());
        assert_eq!(left(&unknown), [("alice's name", NO_PUSHER)]);
    }

    /// #4783: the host names one last pusher and the step another, whom no owners file names but
    /// by another login of theirs: that one gets no mail either, also once the boss looks again
    /// with what the step reported.
    #[test]
    fn a_last_pusher_no_owners_file_names_gets_no_mail_by_another_login() {
        let known = people(&[
            known("alice", "ana", "tenant"),
            known("alias", "ben", "tenant"),
            known("worker", "ben", "tenant"),
        ]);
        let need = ApprovalNeed {
            approvals: Some(1),
            people: vec![asked("alias"), asked("alice")],
            pusher: Some("committer".into()),
            ..ApprovalNeed::default()
        };
        let by_step = ApprovalNeeded {
            pusher: Some("worker".into()),
            ..ApprovalNeeded::default()
        };
        let first = need.needed(&ApprovalFacts::default(), by_step);
        let again = ApprovalNeeded {
            pusher: first.pusher.clone(),
            other_pushers: first.other_pushers.clone(),
            ..ApprovalNeeded::default()
        };
        let again = need.needed(&ApprovalFacts::default(), again);
        for needed in [first, again] {
            assert_eq!(needed.pusher.as_deref(), Some("committer"));
            assert_eq!(needed.other_pushers, ["worker"]);
            let whom = among(&known, &needed);
            assert_eq!(whom.names(), ["alice's name"]);
            assert_eq!(left(&whom), [("alias's name", PUSHER)]);
        }
    }

    /// #4783: Azure Repos names people by the address they sign in with. Someone left out is
    /// named without it, as the log keeps that name.
    #[test]
    fn someone_known_only_by_an_address_is_named_without_it() {
        let needed = ApprovalNeeded {
            pusher: Some("dev".into()),
            people: vec![asked("dan@contoso.example")],
            ..ApprovalNeeded::default()
        };
        let whom = among(&people(&[]), &needed);
        assert_eq!(left(&whom), [("dan", UNKNOWN)]);
        assert_eq!(needed.message().people[0].name, "dan");
    }

    /// #4783: at most 5 people get a pull request's mail, each once, and the next is named.
    #[test]
    fn at_most_5_people_get_a_pull_requests_mail_each_once() {
        let logins: Vec<String> = (1..=6).map(|n| format!("p{n}")).collect();
        let mut all: Vec<Value> = (logins.iter())
            .map(|login| known(login, login, "tenant"))
            .collect();
        all.push(known("p1-too", "p1", "tenant"));
        let needed = ApprovalNeeded {
            pusher: Some("dev".into()),
            people: (["p1", "p1-too"].into_iter())
                .chain(logins[1..].iter().map(String::as_str))
                .map(asked)
                .collect(),
            ..ApprovalNeeded::default()
        };
        let whom = among(&people(&all), &needed);
        assert_eq!(whom.people.len(), MAX_PEOPLE);
        let left = left(&whom);
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left[0].0, "p6's name");
    }

    /// #4783: pull requests share a mail only while no one who gets it opened one of them or
    /// pushed to it last.
    #[test]
    fn no_one_gets_a_mail_that_also_asks_for_a_pull_request_of_their_own() {
        let known = people(&[
            known("alice", "ana", "tenant"),
            known("bob", "ben", "tenant"),
        ]);
        let of = |author: &str, people: &[&str]| {
            let needed = ApprovalNeeded {
                author: Some(author.into()),
                pusher: Some(author.into()),
                people: people.iter().map(|name| asked(name)).collect(),
                ..ApprovalNeeded::default()
            };
            among(&known, &needed)
        };
        let (to_alice, to_bob) = (of("bob", &["alice"]), of("alice", &["bob"]));
        let to_both = of("carol", &["alice", "bob"]);
        assert_eq!(Whom::together(&[&to_alice, &to_bob, &to_alice]), [0, 2]);
        assert_eq!(Whom::together(&[&to_both, &to_alice]), [0]);
        assert_eq!(Whom::together(&[&to_both, &to_both]), [0, 1]);
    }

    /// #4783: with two approvals needed, someone who approved one pull request and can still
    /// approve another gets a mail that asks for the other alone, also by another login of theirs.
    #[test]
    fn who_approved_one_pull_request_gets_no_mail_that_also_asks_for_it() {
        let known = people(&[
            known("ana", "ana", "tenant"),
            known("ana-too", "ana", "tenant"),
            known("ben", "ben", "tenant"),
        ]);
        let policy = Policy {
            required: 2,
            ..Policy::default()
        };
        let of = |approved_by: &[&str]| {
            let reviews = PullReviews {
                reviews: (approved_by.iter())
                    .map(|login| LatestReview {
                        login: (*login).into(),
                        state: "APPROVED".into(),
                        commit: Some("head".into()),
                    })
                    .collect(),
                ..PullReviews::default()
            };
            let approvals = Approvals {
                approved: approved_by.iter().map(|login| (*login).into()).collect(),
                ..Approvals::default()
            };
            let need = need(&policy, &reviews, &approvals, "head", Some("dev")).unwrap();
            let facts = ApprovalFacts {
                owners: vec![asked("ana"), asked("ana-too"), asked("ben")],
                ..ApprovalFacts::default()
            };
            among(&known, &need.needed(&facts, ApprovalNeeded::default()))
        };
        let (first, second) = (of(&[]), of(&["ana"]));
        assert_eq!(first.names(), ["ana's name", "ben's name"]);
        assert_eq!(second.names(), ["ben's name"]);
        assert_eq!(left(&second), [("ana-too's name", APPROVED)]);
        assert_eq!(Whom::together(&[&first, &second]), [0]);
        assert_eq!(Whom::together(&[&second, &first]), [0]);
        assert_eq!(Whom::together(&[&second, &second]), [0, 1]);
    }

    /// #4783: the directory's word for an address counts for about an hour, for the account that
    /// asked alone, and not once the clock is set back.
    #[test]
    fn what_the_directory_said_counts_for_about_an_hour_and_for_its_account_alone() {
        let account = |tenant: &str| WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "alice@contoso.example".into(),
            display_name: "Alice".into(),
            tenant_id: tenant.into(),
            added: 0,
        };
        let (ours, theirs) = (account("tenant"), account("fabrikam"));
        let (checked, start) = (Checked::default(), 1_000_000);
        let kept = |account: &WorkIqAccount, now_ms: i64| checked.lately(account, now_ms).len();
        let ask = || {
            kept(&ours, start);
            checked.keep(&ours, "ana@contoso.example", "ana", start);
        };
        ask();
        assert_eq!(kept(&ours, start + RETRY_MS + 60_000), 1);
        assert_eq!(kept(&ours, start + CHECKED_MS), 0);
        ask();
        assert_eq!(kept(&ours, start - 1), 0);
        ask();
        assert_eq!(kept(&theirs, start), 0);
        assert_eq!(kept(&ours, start), 0);
    }

    /// #4783: a subject is the repository and numbers alone: no title is in it, so neither its
    /// markup nor a line break can be.
    #[test]
    fn a_subject_has_no_title_so_markup_and_line_breaks_cant_get_into_it() {
        let mut message = sample();
        for pull in &mut message.pulls {
            pull.title = "<b>Urgent</b>\r\nBcc: eve@evil.example".into();
        }
        let rendered = render(&message).unwrap();
        let said = subject(&repo(), &rendered);
        assert_eq!(said, "Approval needed: acme/shop PR 101 (+1)");
        message.pulls.truncate(1);
        let one = subject(&repo(), &render(&message).unwrap());
        assert_eq!(one, "Approval needed: acme/shop PR 101");
        let html = rendered.mail_html();
        assert!(!html.contains("<b>Urgent"), "{html}");
        let broken = RepoRef {
            slug: "acme/shop\r\nBcc: eve".into(),
            ..repo()
        };
        assert!(!subject(&broken, &rendered).contains(['\r', '\n']));
    }
}
