//! Listening on github.com (#2188): a pull request follow there listens to the pull request's
//! events instead of looking. It takes them from the agent's shared subscription to the
//! repository's events (see [`crate::github_events`]), which runs one `gh webhook forward` per
//! repository for every part of Proofkin that listens there, renews it every 24 hours or once
//! gh gives another token, and connects it again once it ended. A follow asks it for the repository's `pull_request`,
//! `pull_request_review`, `pull_request_review_comment`, `check_suite` and `push` events. An
//! event wakes the follow, which reads the pull request again (see [`super::read`]) when it is
//! about it: a review submitted, a comment on its lines, its state changed (closed, merged,
//! reopened, a draft or ready), its head changed, a check suite of its head completed, or its
//! base branch moved, which can make it conflict. What an event says is never kept nor given to
//! a model: it only wakes the follow.
//!
//! A repository's follows share one hold on its subscription (#2384), which ends once the last
//! of them stops listening and no other part holds it. After each connect, its follows read
//! their pull requests again, for what they may have missed meanwhile. While it doesn't run,
//! its follows look every so often instead, as on GHE.com and Azure Repos, and say why (see
//! [`super::Followed::looks_instead`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use super::{Followed, Listening, Seen, Thing};
use crate::github_events::{self, Accounts, GithubEvent, Hub, Status, Subject, Subscription};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore};

/// The host whose pull requests a follow listens to.
pub const HOST: &str = github_events::HOST;
/// The repository events a follow asks the subscription for.
pub const EVENTS: [&str; 5] = [
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "check_suite",
    "push",
];
/// The connects in a row that end soon before a follow looks instead for a day.
pub const MAX_TRIES: u32 = github_events::forward::MAX_TRIES;
/// How long a follow's first sync waits for a new subscription to say how its connect went.
const SETTLE_WAIT: Duration = Duration::from_secs(30);
/// Why a follow reads its pull request after it subscribed again once its subscription ended.
const RECONNECTED: &str = "it subscribed again after its subscription ended";
/// Why a follow reads its pull request once it subscribed to its events.
const SUBSCRIBED: &str = "it subscribed to the pull request's events";

/// The follows' holds on the agent's subscriptions, while the agent runs.
pub struct Listener {
    hub: Hub,
    /// Told when an event comes, so the agent looks sooner.
    wake: Arc<Notify>,
    /// The tokens of the repositories' accounts.
    store: Arc<dyn CredentialStore>,
    /// Each repository's subscription, by its key (see [`github_events::key`]).
    repos: HashMap<String, RepoSub>,
}

/// The follows' subscription to a repository's events.
struct RepoSub {
    sub: Subscription,
    /// The follows that use it, by ID.
    follows: BTreeSet<String>,
}

/// A repository, as a follow names it, and the follows that listen to its pull requests' events,
/// each with its pull request's number.
type Following<'a> = (&'a str, Vec<(&'a Followed, u64)>);

/// What kind of event an event is, for a follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Review,
    /// A comment on a pull request's lines: a review's, or a reply in one of its threads.
    Comment,
    PullRequest,
    CheckSuite,
    Push,
}

/// Why `event` wakes the follow of pull request `number`, whose last look saw `seen`: none when
/// it isn't about it (see the module's documentation).
fn about(event: &GithubEvent, number: u64, seen: Option<&Seen>) -> Option<&'static str> {
    let kind = match event.event.as_str() {
        "pull_request_review" => Kind::Review,
        "pull_request_review_comment" => Kind::Comment,
        "pull_request" => Kind::PullRequest,
        "check_suite" => Kind::CheckSuite,
        "push" => Kind::Push,
        _ => return None,
    };
    let action = event.action.as_deref().unwrap_or_default();
    let ours = event.pulls.contains(&number);
    let fact = |name: &str| seen.and_then(|seen| seen.fact(name));
    match kind {
        Kind::Review if ours && action == "submitted" => Some("a review was submitted"),
        Kind::Comment if ours && action == "created" => Some("someone commented on its lines"),
        Kind::PullRequest if ours => match action {
            "closed" | "reopened" | "converted_to_draft" | "ready_for_review" => {
                Some("its state changed")
            }
            "synchronize" => Some("its head changed"),
            "edited" => Some("it was edited"),
            _ => None,
        },
        Kind::CheckSuite if action == "completed" => {
            let head = event.head.as_deref();
            let of_head = head.is_some_and(|head| fact("head") == Some(head));
            (ours || of_head).then_some("a check suite completed")
        }
        Kind::Push => {
            let base = fact("base")?;
            let moved = event.reference.as_deref() == Some(&format!("refs/heads/{base}"));
            moved.then_some("its base branch moved, so it may conflict now")
        }
        _ => None,
    }
}

impl Listener {
    /// A listener on the agent's subscriptions, with no hold yet, which tells `wake` when an
    /// event comes and runs a subscription with the tokens in `store`.
    pub fn new(wake: Arc<Notify>, store: Arc<dyn CredentialStore>) -> Self {
        Self::on(github_events::hub().clone(), wake, store)
    }

    /// A listener on the subscriptions of `hub`.
    pub fn on(hub: Hub, wake: Arc<Notify>, store: Arc<dyn CredentialStore>) -> Self {
        Self {
            hub,
            wake,
            store,
            repos: HashMap::new(),
        }
    }

    /// The subscription follow `id` uses, if any.
    fn of(&self, id: &str) -> Option<&RepoSub> {
        self.repos.values().find(|repo| repo.follows.contains(id))
    }

    /// Whether follow `id` listens now: its repository's subscription runs.
    pub fn listening(&self, id: &str) -> bool {
        self.of(id).is_some_and(|repo| repo.sub.hold().listening())
    }

    /// Whether follow `id` listens, as it is kept with the follow.
    pub fn state(&self, id: &str) -> Option<Listening> {
        let repo = self.of(id)?;
        let status = repo.sub.hold().status()?;
        let shared = u32::try_from(repo.follows.len()).unwrap_or(u32::MAX);
        let connects = u32::try_from(status.reconnects).unwrap_or(u32::MAX);
        let (on, since, why) = match &status.status {
            Status::Listening { since, .. } => (true, Some(*since), None),
            Status::Looking { why, detail } => {
                let mut said = why.says().to_owned();
                if let Some(fix) = why.fix() {
                    said.push_str(&format!(" ({fix})"));
                }
                if let Some(detail) = detail {
                    said.push_str(&format!("; {detail}"));
                }
                (false, None, Some(said))
            }
        };
        Some(Listening {
            on,
            since,
            connects,
            shared,
            why,
        })
    }

    /// Holds the subscriptions of the follows of `follows` that listen to their pull requests'
    /// events, one per repository, which run through `gh` with each repository's account, and
    /// lets go of those no follow listens with any more; returns the follows to read now, each
    /// with why: an event about its pull request, or a connect.
    pub async fn sync(
        &mut self,
        profile: &Profile,
        gh: &Cli,
        follows: &[&Followed],
    ) -> BTreeMap<String, Vec<&'static str>> {
        let mut repos: BTreeMap<String, Following<'_>> = BTreeMap::new();
        for follow in follows {
            if !follow.following() || !follow.thing.listens() {
                continue;
            }
            let Thing::PullRequest { repo, number } = &follow.thing else {
                continue;
            };
            let (_, users) = repos
                .entry(github_events::key(repo))
                .or_insert_with(|| (repo.as_str(), Vec::new()));
            users.push((follow, *number));
        }
        self.repos.retain(|key, _| repos.contains_key(key));
        let mut wakes: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
        let mut woke = |id: &str, why: &'static str| {
            let whys = wakes.entry(id.to_owned()).or_default();
            if !whys.contains(&why) {
                whys.push(why);
            }
        };
        for (key, (repo, users)) in repos {
            let ids: BTreeSet<String> = users.iter().map(|(f, _)| f.id.clone()).collect();
            let joined: BTreeSet<String> = match self.repos.get(&key) {
                Some(held) => ids.difference(&held.follows).cloned().collect(),
                None => {
                    let accounts = Accounts::new(&profile.dir, gh.clone(), self.store.clone());
                    let hold = self.hub.hold_with(repo, Arc::new(accounts));
                    let sub = hold.subscribe_with(&EVENTS, Subject::Repository, self.wake.clone());
                    drop(hold);
                    let _ = tokio::time::timeout(SETTLE_WAIT, sub.hold().settled()).await;
                    let follows = BTreeSet::new();
                    self.repos.insert(key.clone(), RepoSub { sub, follows });
                    ids.clone()
                }
            };
            let held = self.repos.get_mut(&key).expect("it holds the repository");
            held.follows = ids;
            if held.sub.reconnected() {
                let why = if held.sub.hold().reconnects() > 1 {
                    RECONNECTED
                } else {
                    SUBSCRIBED
                };
                held.follows.iter().for_each(|id| woke(id, why));
            }
            if held.sub.hold().listening() {
                joined.iter().for_each(|id| woke(id, SUBSCRIBED));
            }
            for event in held.sub.heard() {
                for (follow, number) in &users {
                    if let Some(why) = about(&event, *number, follow.seen.as_ref()) {
                        woke(&follow.id, why);
                    }
                }
            }
        }
        wakes
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Each event a subscription hears is read for what it is about only: a review submitted
    /// on the pull request, a comment made on its lines, its state or head changed, a check
    /// suite of it or of its head completed, and a push to its base branch wake its follow; the
    /// same events about another pull request, another branch's push, a review or a comment
    /// edited, and what isn't an event don't. A payload wrapped with its headers counts as the
    /// payload alone.
    #[test]
    fn an_event_wakes_a_follow_only_when_it_is_about_its_pull_request() {
        let seen = Seen {
            at: 0,
            facts: BTreeMap::from([
                ("head".to_owned(), "abc".to_owned()),
                ("base".to_owned(), "main".to_owned()),
            ]),
        };
        let woken = |value: Value| {
            GithubEvent::of("github.com/o/r", &value).and_then(|e| about(&e, 12, Some(&seen)))
        };
        let pull = |action: &str, number: u64| {
            json!({ "action": action, "number": number,
                    "pull_request": { "number": number } })
        };
        let review = |action: &str, number: u64| {
            json!({ "action": action, "review": { "state": "approved" },
                    "pull_request": { "number": number } })
        };
        let comment = |action: &str, number: u64| {
            json!({ "action": action, "comment": { "in_reply_to_id": 7 },
                    "pull_request": { "number": number } })
        };
        let suite = |numbers: &[u64], head: &str| {
            let pulls: Vec<Value> = numbers.iter().map(|n| json!({ "number": n })).collect();
            json!({ "action": "completed",
                    "check_suite": { "head_sha": head, "pull_requests": pulls } })
        };
        let push = |reference: &str| json!({ "ref": reference, "before": "a", "after": "b" });

        assert_eq!(
            woken(review("submitted", 12)),
            Some("a review was submitted")
        );
        assert_eq!(
            woken(comment("created", 12)),
            Some("someone commented on its lines")
        );
        assert_eq!(woken(pull("closed", 12)), Some("its state changed"));
        assert_eq!(woken(pull("synchronize", 12)), Some("its head changed"));
        assert_eq!(woken(suite(&[12], "fff")), Some("a check suite completed"));
        assert_eq!(woken(suite(&[], "abc")), Some("a check suite completed"));
        let moved = Some("its base branch moved, so it may conflict now");
        assert_eq!(woken(push("refs/heads/main")), moved);
        let wrapped = json!({
            "header": { "X-GitHub-Event": ["pull_request"] },
            "body": pull("reopened", 12).to_string(),
        });
        assert_eq!(woken(wrapped), Some("its state changed"));

        for other in [
            review("submitted", 13),
            review("edited", 12),
            comment("created", 13),
            comment("edited", 12),
            pull("closed", 13),
            pull("labeled", 12),
            suite(&[13], "fff"),
            push("refs/heads/feature"),
            json!({ "zen": "Keep it logically awesome." }),
        ] {
            assert_eq!(woken(other.clone()), None, "{other}");
        }
    }
}
